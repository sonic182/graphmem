import assert from "node:assert/strict";
import { chmod, cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { compactionGuidance, guidance, subagentGuidance } from "../plugin/guidance.js";

const root = fileURLToPath(new URL("../", import.meta.url));
const cli = await readFile(path.join(root, "docs/cli.md"), "utf8");
const commands = new Set([...cli.matchAll(/^## `gmem (\w+)/gm)].map(match => match[1]));
const codeCommands = new Set([...cli.matchAll(/`gmem code (\w+)/g)].map(match => match[1]));
const removedNames = /\bmcp\b|`(recall|inspect)`|\b(find_symbol|code_outline|code_imports|code_diff|list_scopes)\b|gmem:\/\//i;

function cliCalls(text) {
  return [...text.matchAll(/\bgmem (code )?([a-z][a-z-]*)/g)]
    .filter(([, , word]) => !["is", "binary", "executable", "and", "or", "on", "in"].includes(word));
}

async function skillTexts() {
  const dir = path.join(root, "plugin/skills");
  const texts = [];
  for (const name of await readdir(dir)) {
    texts.push(await readFile(path.join(dir, name, "SKILL.md"), "utf8"));
  }
  return texts;
}

test("docs/cli.md lists the commands the guidance can name", () => {
  for (const name of ["search", "remember", "update", "relate", "show", "list", "graph", "forget", "scopes"]) {
    assert.ok(commands.has(name), name);
  }
  assert.deepEqual([...codeCommands].sort(), ["diff", "find", "imports", "index", "outline"]);
});

test("guidance and skills name only existing gmem commands and no MCP tools", async () => {
  const texts = [guidance(), subagentGuidance(), compactionGuidance(), ...await skillTexts()];
  for (const text of texts) {
    assert.doesNotMatch(text, removedNames);
    for (const [call, code, word] of cliCalls(text)) {
      assert.ok((code ? codeCommands : commands).has(word), call);
    }
  }
});

test("guidance runs a custom executable by its quoted path", () => {
  const text = guidance("/opt/my tools/gmem");
  const quote = process.platform === "win32" ? '"' : "'";
  assert.ok(text.includes(`${quote}/opt/my tools/gmem${quote} search`));
  assert.ok(text.includes(`${quote}/opt/my tools/gmem${quote} code find`));
  assert.doesNotMatch(text, /`gmem /);
});

async function installedHook(run) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "graphmem-hook-test-"));
  try {
    await cp(path.join(root, "plugin"), path.join(dir, "plugin"), { recursive: true });
    await run(path.join(dir, "plugin/hooks/graphmem-context.js"), dir);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

function runHook(script, event, pathValue) {
  return spawnSync(process.execPath, [script, event], { encoding: "utf8", env: { ...process.env, PATH: pathValue } });
}

test("without gmem, session start only notes it and subagents get nothing", async () => {
  await installedHook(async (script, dir) => {
    const start = runHook(script, "SessionStart", dir);
    assert.equal(start.status, 0, start.stderr);
    const output = JSON.parse(start.stdout);
    assert.match(output.systemMessage, /gmem not found/);
    assert.equal(output.hookSpecificOutput, undefined);
    const sub = runHook(script, "SubagentStart", dir);
    assert.equal(sub.status, 0, sub.stderr);
    assert.equal(sub.stdout, "");
  });
});

test("hooks inject guidance from the plugin directory alone once gmem resolves", { skip: process.platform === "win32" }, async () => {
  await installedHook(async (script, dir) => {
    const bin = path.join(dir, "bin");
    await mkdir(bin);
    await writeFile(path.join(bin, "gmem"), "#!/bin/sh\necho 'gmem 0.9.0'\n");
    await chmod(path.join(bin, "gmem"), 0o755);
    const start = runHook(script, "SessionStart", bin);
    assert.equal(start.status, 0, start.stderr);
    const output = JSON.parse(start.stdout);
    assert.equal(output.hookSpecificOutput.hookEventName, "SessionStart");
    assert.equal(output.hookSpecificOutput.additionalContext, guidance());
    assert.ok(output.systemMessage);
    const sub = JSON.parse(runHook(script, "SubagentStart", bin).stdout);
    assert.equal(sub.hookSpecificOutput.additionalContext, subagentGuidance());
    assert.equal(sub.systemMessage, undefined);
  });
});
