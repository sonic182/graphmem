import os from "node:os";
import path from "node:path";
import { binaryInfo, commandFor, installBinary, missingBinaryMessage, resolveBinary, validateBinary } from "../../../scripts/binary.js";
import { guidance } from "../../guidance.js";

/** @param {import("@earendil-works/pi-coding-agent").ExtensionAPI} pi */
export default function (pi) {
  let injected = false;
  let command;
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
      command = commandFor(executable);
      report(ctx, `Graphmem is ready: ${executable}.`);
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
    command = undefined;
    await startSetup(ctx);
  });
  pi.on("session_shutdown", () => { controller.abort(); });

  pi.on("before_agent_start", () => {
    if (injected || !command) return;
    injected = true;
    return { message: { customType: "graphmem", content: guidance(command), display: false } };
  });
}

function expandPath(input, cwd) {
  return input.startsWith("~/") ? path.join(os.homedir(), input.slice(2)) : path.resolve(cwd, input);
}
