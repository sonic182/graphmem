import { fileURLToPath } from "node:url";
import { missingBinaryMessage, resolveBinary } from "../../scripts/binary.js";

const GUIDANCE = `Graphmem (gmem) is available as a CLI for durable project memory. Run it from the shell.

Recall: before investigating or changing code for a substantive task (coding, debugging, review, refactoring, planning, maintenance), run \`gmem search "<query>" --limit 5\` once, with a query naming the concrete component, symbol, error, or decision. Natural language and paraphrases work.

Read the result critically: a weak or off-topic result means "nothing known" - continue from the code rather than treating it as fact.

Remember: after verifying a durable decision, convention, constraint, or resolved failure cause, run \`gmem remember "<text>" --type decision\` with a self-contained statement. Shape a durable save as \`**What**\` (the fact or decision), \`**Why**\` (what motivated it), \`**Where**\` (files or components affected), and \`**Learned**\` (the gotcha, omit if none); a single fact may stay one line.

Skip both for logistical or no-code requests, and when Graphmem is unavailable. Never store secrets, private data, speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

Code navigation: use \`gmem code find <name>\`, \`gmem code outline <file>\`, \`gmem code imports <file>\`, and \`gmem code diff <base> [head]\` to find a definition by name, to list a file's symbols or imports, or to list the symbols changed between Git revisions before grepping or reading whole files; they keep their own index fresh. Use \`rg\`/\`ast-grep\` for plain text, call sites, and references, which they do not index. Before the first code lookup of the session, load the \`graphmem-code-analysis\` skill for which command fits a task and how to read its results.

Load the \`graphmem-for-dev\` skill before storing anything. Entity and relation writes and \`update\` are temporarily unavailable on this experimental branch.`;

const COMPACTION = `Graphmem (gmem) CLI memory guidance: keep durable decisions, conventions, constraints, and resolved failure causes across compaction. Search with \`gmem search\` before storing a duplicate.`;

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
  let ready = false;
  function available() {
    ready ||= Boolean(resolveBinary());
    return ready;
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
        system.push(GUIDANCE);
      }
    },
    "experimental.session.compacting": async (_input, output) => {
      if (!available()) return;
      const context = output.context ??= [];
      if (!context.some((entry) => typeof entry === "string" && entry.includes("Graphmem (gmem)"))) {
        context.push(COMPACTION);
      }
    },
  };
};

export default GraphmemPlugin;
