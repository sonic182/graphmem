import { fileURLToPath } from "node:url";
import { commandFor, missingBinaryMessage, resolveBinary } from "../../scripts/binary.js";
import { compactionGuidance, guidance } from "../guidance.js";

function skillsDir() {
  return fileURLToPath(new URL("../skills", import.meta.url));
}

function ensureSkillsPath(cfg) {
  const dir = skillsDir();
  cfg.skills ??= {};
  const paths = cfg.skills.paths;
  if (Array.isArray(paths)) {
    if (!paths.includes(dir)) paths.push(dir);
  } else {
    cfg.skills.paths = [dir];
  }
}

export const GraphmemPlugin = async () => {
  let reported = false;
  let command;
  function available() {
    if (!command) {
      const executable = resolveBinary();
      if (executable) command = commandFor(executable);
    }
    return Boolean(command);
  }
  return {
    config: async cfg => {
      ensureSkillsPath(cfg);
      if (available() || reported) return;
      reported = true;
      console.error(`${missingBinaryMessage()}\nAfter explicit installation, restart OpenCode.`);
    },
    "experimental.chat.system.transform": async (_input, output) => {
      if (!available()) return;
      const system = output.system ??= [];
      if (!system.some((entry) => typeof entry === "string" && entry.includes("Graphmem (gmem)"))) {
        system.push(guidance(command));
      }
    },
    "experimental.session.compacting": async (_input, output) => {
      if (!available()) return;
      const context = output.context ??= [];
      if (!context.some((entry) => typeof entry === "string" && entry.includes("Graphmem (gmem)"))) {
        context.push(compactionGuidance(command));
      }
    },
  };
};

export default GraphmemPlugin;
