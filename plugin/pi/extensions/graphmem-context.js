import os from "node:os";
import path from "node:path";
import { binaryInfo, installBinary, missingBinaryMessage, resolveBinary, validateBinary } from "../../../scripts/binary.js";

// Session-start guidance, the pi equivalent of the Claude Code/Codex
// SessionStart hook. Injected once per session, before the first agent run.
const GUIDANCE = `Graphmem (gmem) is available as a CLI for durable project memory. Run it from the shell.

Recall: before investigating or changing code for a substantive task (coding, debugging, review, refactoring, planning, maintenance), run \`gmem search "<query>" --limit 5\` once, with a query naming the concrete component, symbol, error, or decision. Natural language and paraphrases work.

Read the result critically: a weak or off-topic result means "nothing known" - continue from the code rather than treating it as fact.

Remember: after verifying a durable decision, convention, constraint, or resolved failure cause, run \`gmem remember "<text>" --type decision\` with a self-contained statement. Shape a durable save as \`**What**\` (the fact or decision), \`**Why**\` (what motivated it), \`**Where**\` (files or components affected), and \`**Learned**\` (the gotcha, omit if none); a single fact may stay one line.

Skip both for logistical or no-code requests, and when Graphmem is unavailable. Never store secrets, private data, speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

Code navigation: use \`gmem code find <name>\`, \`gmem code outline <file>\`, \`gmem code imports <file>\`, and \`gmem code diff <base> [head]\` to find a definition by name, to list a file's symbols or imports, or to list the symbols changed between Git revisions before grepping or reading whole files; they keep their own index fresh. Use \`rg\`/\`ast-grep\` for plain text, call sites, and references, which they do not index. Before the first code lookup of the session, load the \`graphmem-code-analysis\` skill for which command fits a task and how to read its results.

Load the \`graphmem-for-dev\` skill before storing anything. Entity and relation writes and \`update\` are temporarily unavailable on this experimental branch.`;

/** @param {import("@earendil-works/pi-coding-agent").ExtensionAPI} pi */
export default function (pi) {
  let injected = false;
  let ready = false;
  let setup;
  let controller = new AbortController();

  function report(ctx, message, error = false) {
    if (ctx.mode === "tui" && ctx.hasUI) ctx.ui.notify(message, error ? "error" : "info");
    else console.error(message);
  }

  async function ensureBinary(ctx, customPath) {
    const signal = controller.signal;
    try {
      let executable = customPath ? validateBinary(expandPath(customPath, ctx.cwd)) : resolveBinary();
      if (!executable && ctx.mode === "tui" && ctx.hasUI) {
        const choice = await ctx.ui.select(
          binaryInfo.target
            ? `Graphmem needs gmem ${binaryInfo.version} for ${binaryInfo.platform}. Download from GitHub and verify its checksum?`
            : `No prebuilt gmem for ${binaryInfo.platform}. Use a trusted source-built executable or defer setup.`,
          binaryInfo.target ? ["Download", "Use existing executable", "Not now"] : ["Use existing executable", "Not now"],
        );
        signal.throwIfAborted();
        if (choice === "Download" && binaryInfo.target) {
          report(ctx, `Downloading and verifying gmem ${binaryInfo.version}…`);
          executable = await installBinary({ signal });
        } else if (choice === "Use existing executable") {
          const input = await ctx.ui.input("Path to a trusted gmem executable", "/absolute/path/to/gmem");
          signal.throwIfAborted();
          if (input?.trim()) executable = validateBinary(expandPath(input.trim(), ctx.cwd));
          else return;
        } else {
          report(ctx, "Graphmem setup deferred. Run /graphmem-setup when ready.");
          return;
        }
      }
      signal.throwIfAborted();
      if (!executable) {
        report(ctx, `${missingBinaryMessage()}\nAfter installing, restart Pi or run /graphmem-setup.`);
        return;
      }
      ready = true;
      report(ctx, `Graphmem is ready: ${executable}. Agents run it as \`gmem\`, so keep it on PATH.`);
    } catch (error) {
      if (!signal.aborted) report(ctx, `Graphmem setup failed: ${error.message}\nRun /graphmem-setup to retry.`, true);
    }
  }

  function startSetup(ctx, customPath) {
    if (setup) return setup;
    const pending = ensureBinary(ctx, customPath).finally(() => {
      if (setup === pending) setup = undefined;
    });
    setup = pending;
    return pending;
  }

  pi.registerCommand("graphmem-setup", {
    description: "Set up Graphmem with consent, or use a trusted executable path",
    handler: (args, ctx) => startSetup(ctx, args.trim() || undefined),
  });

  pi.on("session_start", async (_event, ctx) => {
    controller.abort();
    controller = new AbortController();
    setup = undefined;
    injected = false;
    ready = false;
    await startSetup(ctx);
  });
  pi.on("session_shutdown", () => { controller.abort(); });

  pi.on("before_agent_start", () => {
    if (injected || !ready) return;
    injected = true;
    return { message: { customType: "graphmem", content: GUIDANCE, display: false } };
  });
}

function expandPath(input, cwd) {
  return input.startsWith("~/") ? path.join(os.homedir(), input.slice(2)) : path.resolve(cwd, input);
}
