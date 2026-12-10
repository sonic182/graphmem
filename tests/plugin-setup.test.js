import assert from "node:assert/strict";
import { chmod, copyFile, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import test from "node:test";

const root = new URL("../", import.meta.url);

async function fixture(run) {
  const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), "graphmem-plugin-test-")));
  const originalPath = process.env.PATH;
  const originalAgent = process.env.PI_CODING_AGENT_DIR;
  const originalError = console.error;
  try {
    for (const name of ["scripts/binary.js", "scripts/gmem.js", "scripts/npm-install.js", "plugin/guidance.js", "plugin/pi/extensions/graphmem-context.js", "plugin/opencode/index.js"]) {
      await mkdir(path.dirname(path.join(dir, name)), { recursive: true });
      await copyFile(new URL(name, root), path.join(dir, name));
    }
    await writeFile(path.join(dir, "package.json"), JSON.stringify({ type: "module", version: "0.9.0" }));
    process.env.PATH = "";
    process.env.PI_CODING_AGENT_DIR = path.join(dir, "agent");
    const messages = [];
    console.error = message => messages.push(message);
    const { default: extension } = await import(pathToFileURL(path.join(dir, "plugin/pi/extensions/graphmem-context.js")));
    const events = {};
    const commands = {};
    const pi = {
      on: (name, handler) => { events[name] = handler; },
      registerCommand: (name, command) => { commands[name] = command; },
    };
    extension(pi);
    const ctx = {
      cwd: dir, mode: "print", hasUI: false, isProjectTrusted: () => false,
      ui: { notify: message => messages.push(message) },
    };
    const { default: openCodePlugin } = await import(pathToFileURL(path.join(dir, "plugin/opencode/index.js")));
    await run({ dir, events, commands, ctx, messages, openCodePlugin });
  } finally {
    if (originalPath === undefined) delete process.env.PATH; else process.env.PATH = originalPath;
    if (originalAgent === undefined) delete process.env.PI_CODING_AGENT_DIR; else process.env.PI_CODING_AGENT_DIR = originalAgent;
    console.error = originalError;
    await rm(dir, { recursive: true, force: true });
  }
}

// These tests cover the Pi lifecycle boundary, not the downloader's checksum contract.
test("Pi refusal never downloads or injects guidance", async () => {
  await fixture(async ({ events, commands, ctx, messages }) => {
    let prompts = 0;
    ctx.mode = "tui";
    ctx.hasUI = true;
    ctx.ui.select = async () => { prompts++; return "Not now"; };
    const fetch = global.fetch;
    let downloads = 0;
    global.fetch = () => { downloads++; throw new Error("No download allowed"); };
    try {
      await events.session_start({}, ctx);
      assert.equal(await events.before_agent_start({}, ctx), undefined);
      assert.equal(await events.before_agent_start({}, ctx), undefined);
      assert.equal(prompts, 1);
      assert.ok(messages.some(message => message.includes("/graphmem-setup")));
      await commands["graphmem-setup"].handler("", ctx);
      assert.equal(prompts, 2, "only an explicit retry asks again");
      assert.equal(downloads, 0);
    } finally { global.fetch = fetch; }
  });
});

test("Pi headless setup gives an absolute installer command without prompting", async () => {
  await fixture(async ({ dir, events, ctx, messages }) => {
    ctx.mode = "rpc";
    ctx.hasUI = true;
    ctx.ui.select = () => { assert.fail("RPC must not wait for approval input"); };
    await events.session_start({}, ctx);
    assert.ok(messages.some(message => message.includes(path.join(dir, "scripts/npm-install.js"))));
  });
});

test("Pi custom executable enables guidance once", { skip: process.platform === "win32" }, async () => {
  await fixture(async ({ dir, events, commands, ctx }) => {
    const executable = path.join(dir, "custom gmem");
    await writeFile(executable, "#!/bin/sh\necho 'gmem 0.9.0'\n");
    await chmod(executable, 0o755);
    assert.equal(await events.before_agent_start({}, ctx), undefined);
    await commands["graphmem-setup"].handler(executable, ctx);
    const message = (await events.before_agent_start({}, ctx)).message.content;
    const quote = process.platform === "win32" ? '"' : "'";
    assert.ok(message.includes(`${quote}${executable}${quote} search`), "guidance runs the configured executable");
    assert.doesNotMatch(message, /MCP/);
    assert.equal(await events.before_agent_start({}, ctx), undefined);
  });
});

test("Pi approval downloads only after consent and enables guidance for the verified package binary", { skip: process.platform === "win32" }, async () => {
  await fixture(async ({ dir, events, ctx }) => {
    const payload = path.join(dir, "payload");
    await mkdir(payload);
    await writeFile(path.join(payload, "gmem"), "#!/bin/sh\necho 'gmem 0.9.0'\n");
    const archive = path.join(dir, "release.tar.gz");
    const result = spawnSync("/usr/bin/tar", ["-czf", archive, "-C", payload, "gmem"], { env: { ...process.env, PATH: "/usr/bin:/bin" } });
    assert.equal(result.status, 0);
    const bytes = await readFile(archive);
    const digest = createHash("sha256").update(bytes).digest("hex");
    const target = process.platform === "darwin" ? `${process.arch === "arm64" ? "aarch64" : "x86_64"}-apple-darwin` : "x86_64-unknown-linux-gnu";
    const archiveName = `gmem-0.9.0-${target}.tar.gz`;
    let approve;
    let shown;
    const prompted = new Promise(resolve => { shown = resolve; });
    ctx.mode = "tui";
    ctx.hasUI = true;
    ctx.ui.select = () => { shown(); return new Promise(resolve => { approve = resolve; }); };
    const fetch = global.fetch;
    let requests = 0;
    global.fetch = async url => {
      requests++;
      if (url.endsWith(`/${archiveName}`)) return new Response(bytes);
      if (url.endsWith("/SHA256SUMS")) return new Response(`${digest}  ${archiveName}\n`);
      throw new Error(`Unexpected URL: ${url}`);
    };
    try {
      const setup = events.session_start({}, ctx);
      await prompted;
      assert.equal(requests, 0);
      // Only extraction needs tar on PATH; no host gmem may leak into this fixture.
      const tools = path.join(dir, "tools");
      await mkdir(tools);
      await symlink("/usr/bin/tar", path.join(tools, "tar"));
      await symlink("/usr/bin/gzip", path.join(tools, "gzip"));
      process.env.PATH = tools;
      approve("Download");
      await setup;
      assert.equal(requests, 2);
      assert.ok((await events.before_agent_start({}, ctx)).message.content.includes("Graphmem"));
    } finally { global.fetch = fetch; }
  });
});

test("Pi shutdown invalidates a pending approval without downloading", async () => {
  await fixture(async ({ events, ctx }) => {
    let approve;
    let shown;
    const prompted = new Promise(resolve => { shown = resolve; });
    ctx.mode = "tui";
    ctx.hasUI = true;
    ctx.ui.select = () => { shown(); return new Promise(resolve => { approve = resolve; }); };
    const fetch = global.fetch;
    let requests = 0;
    global.fetch = async () => { requests++; throw new Error("Unexpected network"); };
    try {
      const setup = events.session_start({}, ctx);
      await prompted;
      events.session_shutdown();
      approve("Download");
      await setup;
      assert.equal(requests, 0);
    } finally { global.fetch = fetch; }
  });
});

test("OpenCode missing binary reports one runnable command, with no guidance", async () => {
  await fixture(async ({ dir, openCodePlugin, messages }) => {
    const hooks = await openCodePlugin();
    const config = {};
    await hooks.config(config);
    await hooks.config(config);
    assert.equal(config.mcp, undefined);
    assert.deepEqual(config.skills.paths, [path.join(dir, "plugin/skills")]);
    assert.equal(messages.length, 1);
    assert.ok(messages[0].includes(path.join(dir, "scripts/npm-install.js")));
    const output = { system: [], context: [] };
    await hooks["experimental.chat.system.transform"]({}, output);
    await hooks["experimental.session.compacting"]({}, output);
    assert.deepEqual(output, { system: [], context: [] });
  });
});

test("OpenCode injects CLI guidance once the gmem binary resolves", { skip: process.platform === "win32" }, async () => {
  await fixture(async ({ dir, openCodePlugin, messages }) => {
    const hooks = await openCodePlugin();
    const executable = path.join(dir, "bin/gmem");
    await mkdir(path.dirname(executable));
    await writeFile(executable, "#!/bin/sh\necho 'gmem 0.9.0'\n");
    await chmod(executable, 0o755);
    process.env.PATH = path.dirname(executable);
    await hooks.config({});
    assert.deepEqual(messages, []);
    const output = { system: [], context: [] };
    await hooks["experimental.chat.system.transform"]({}, output);
    await hooks["experimental.chat.system.transform"]({}, output);
    await hooks["experimental.session.compacting"]({}, output);
    assert.equal(output.system.length, 1);
    assert.ok(output.system[0].includes("`gmem search"), "a PATH-resolved binary is called plain gmem");
    assert.doesNotMatch(output.system[0], /MCP/);
    assert.equal(output.context.length, 1);
  });
});

test("OpenCode names the executable by path when an earlier gmem on PATH is unusable", { skip: process.platform === "win32" }, async () => {
  await fixture(async ({ dir, openCodePlugin }) => {
    const hooks = await openCodePlugin();
    const broken = path.join(dir, "broken");
    const good = path.join(dir, "good");
    await mkdir(broken);
    await mkdir(good);
    await writeFile(path.join(broken, "gmem"), "#!/bin/sh\nexit 1\n");
    await writeFile(path.join(good, "gmem"), "#!/bin/sh\necho 'gmem 0.9.0'\n");
    await chmod(path.join(broken, "gmem"), 0o755);
    await chmod(path.join(good, "gmem"), 0o755);
    process.env.PATH = [broken, good].join(path.delimiter);
    const output = { system: [] };
    await hooks["experimental.chat.system.transform"]({}, output);
    assert.ok(output.system[0].includes(`${path.join(good, "gmem")} search`));
  });
});
