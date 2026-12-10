const CODE = (gmem) => `Code navigation: use \`${gmem} code find <name>\`, \`${gmem} code outline <file>\`, \`${gmem} code imports <file>\`, and \`${gmem} code diff <base> [head]\` to find a definition by name, to list a file's symbols or imports, or to list the symbols changed between Git revisions before grepping or reading whole files; they keep their own index fresh. Use \`rg\`/\`ast-grep\` for plain text, call sites, and references, which they do not index. Before the first code lookup of the session, load the \`graphmem-code-analysis\` skill for which command fits a task and how to read its results.`;

const INTRO = (gmem) => `Graphmem (gmem) is available as a CLI for durable project memory. Run it from the shell.${
  gmem === "gmem" ? "" : `\n\nThe executable is ${gmem}. Skills and docs call it \`gmem\`: run it by this path wherever they do.`
}`;

export function shellWord(command) {
  if (/^[\w@%+=:,./-]+$/.test(command)) return command;
  return process.platform === "win32" ? `"${command}"` : `'${command.replaceAll("'", "'\\''")}'`;
}

export function guidance(command = "gmem") {
  const gmem = shellWord(command);
  return `${INTRO(gmem)}

Recall: before investigating or changing code for a substantive task (coding, debugging, review, refactoring, planning, maintenance), run \`${gmem} search "<query>" --limit 5 --format json\` once, with a query naming the concrete component, symbol, error, or decision. Natural language and paraphrases work. Set \`GRAPHMEM_SOURCE=agent\` in the environment of \`search\` and \`show\` so the recall is logged as agent use.

Read the result critically: a weak or off-topic result means "nothing known" - continue from the code rather than treating it as fact.

Remember: after verifying a durable decision, convention, constraint, or resolved failure cause, run \`${gmem} remember "<text>" --type decision\` with a self-contained statement. Shape a durable save as \`**What**\` (the fact or decision), \`**Why**\` (what motivated it), \`**Where**\` (files or components affected), and \`**Learned**\` (the gotcha, omit if none); a single fact may stay one line.

Skip both for logistical or no-code requests, and when Graphmem is unavailable. Never store secrets, private data, speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

${CODE(gmem)}

Load the \`graphmem-for-dev\` skill before storing anything.`;
}

export function subagentGuidance(command = "gmem") {
  const gmem = shellWord(command);
  return `${INTRO(gmem)}

If your task involves code, run \`${gmem} search "<query>" --limit 5 --format json\` once, with a query naming the concrete component, symbol, error, or decision. Treat a weak or off-topic result as "nothing known" and continue from the code.

${CODE(gmem)}

Do not run \`${gmem} remember\`, \`${gmem} update\`, \`${gmem} relate\`, or \`${gmem} forget\`. Report what you found and let the main agent decide what is durable enough to store, so parallel agents do not write duplicate or unverified memories.`;
}

export function compactionGuidance(command = "gmem") {
  const gmem = shellWord(command);
  return `Graphmem (gmem) CLI memory guidance: keep durable decisions, conventions, constraints, and resolved failure causes across compaction. Run \`${gmem} search\` before storing a duplicate.`;
}
