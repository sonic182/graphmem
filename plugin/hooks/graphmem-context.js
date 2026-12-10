const eventName = process.argv[2];

const CODE = `Code navigation: use \`gmem code find <name>\`, \`gmem code outline <file>\`, \`gmem code imports <file>\`, and \`gmem code diff <base> [head]\` to find a definition by name, to list a file's symbols or imports, or to list the symbols changed between Git revisions before grepping or reading whole files; they keep their own index fresh. Use \`rg\`/\`ast-grep\` for plain text, call sites, and references, which they do not index. Before the first code lookup of the session, load the \`graphmem-code-analysis\` skill for which command fits a task and how to read its results.`;

const MAIN = `Graphmem (gmem) is available as a CLI for durable project memory. Run it from the shell.

Recall: before investigating or changing code for a substantive task (coding, debugging, review, refactoring, planning, maintenance), run \`gmem search "<query>" --limit 5\` once, with a query naming the concrete component, symbol, error, or decision. Natural language and paraphrases work.

Read the result critically: a weak or off-topic result means "nothing known" - continue from the code rather than treating it as fact.

Remember: after verifying a durable decision, convention, constraint, or resolved failure cause, run \`gmem remember "<text>" --type decision\` with a self-contained statement. Shape a durable save as \`**What**\` (the fact or decision), \`**Why**\` (what motivated it), \`**Where**\` (files or components affected), and \`**Learned**\` (the gotcha, omit if none); a single fact may stay one line.

Skip both for logistical or no-code requests, and when Graphmem is unavailable. Never store secrets, private data, speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

${CODE}

Load the \`graphmem-for-dev\` skill before storing anything. Entity and relation writes and \`update\` are temporarily unavailable on this experimental branch.`;

const SUBAGENT = `Graphmem (gmem) is available as a CLI for durable project memory. Run it from the shell.

If your task involves code, run \`gmem search "<query>" --limit 5\` once, with a query naming the concrete component, symbol, error, or decision. Treat a weak or off-topic result as "nothing known" and continue from the code.

${CODE}

Do not run \`gmem remember\` or \`gmem forget\`. Report what you found and let the main agent decide what is durable enough to store, so parallel agents do not write duplicate or unverified memories.`;

const output = {
  hookSpecificOutput: {
    hookEventName: eventName,
    additionalContext: eventName === 'SubagentStart' ? SUBAGENT : MAIN,
  },
};

if (eventName !== 'SubagentStart') {
  output.systemMessage = 'GRAPHMEM: memory guidance active';
}

process.stdout.write(JSON.stringify(output));
