---
name: graphmem-for-dev
description: Recalls and stores durable project knowledge with the Graphmem (gmem) CLI - past decisions and their rationale, repository conventions, invariants and constraints, resolved failure causes. Use at the start of a coding, debugging, refactoring, review, planning or maintenance task to recover context that is not in the code, and afterwards to record what the next session would otherwise have to work out again. Also use when the user asks what was decided before, why something is the way it is, or to remember or forget a project fact, and whenever the gmem search, remember, show, list, graph or forget commands are in play.
compatibility: Requires the gmem binary on PATH. Entity and relation writes and `update` are temporarily unavailable on this experimental CLI-only branch.
---

# Graphmem for software development

Use this skill when `gmem` is installed and a coding, debugging, review, planning, or maintenance task could benefit from durable project context. Do not use it for ordinary questions that have no future project value.

Graphmem has two stores: scoped narrative memory (`search`, `remember`, `show`, `list`, `forget`) and an unscoped entity graph (`graph`). `search` ranks over both: it scores memories by meaning, scores the entities and relations the query matches, and propagates rank along graph edges.

Temporarily unavailable on this branch: attaching entities or relations to a memory, `relate`, and `update`. To revise a stale memory, `forget` it and `remember` the corrected full text.

## During development

Before investigating or changing code for every substantive task, run `gmem search "<query>" --limit 5` once, with a concise query containing the concrete component, symbol, error, or decision. Natural language and paraphrases work. Skip this only for direct no-code or logistical requests, or when `gmem` is unavailable.

Read the result critically. `search` always returns its best candidates, even when the store holds nothing relevant, and scores are relative within one query. Treat a result whose score is far below the top one, or whose content does not address the task, as "nothing known" and continue from the code.

Do not repeat the same search within a task. `gmem show <id>` prints one memory with its entities and relations; `gmem list --limit 20 --offset 0` pages through the stored memories; `gmem graph <kind> <name> --direction both --max-depth 2` inspects the graph around an entity.

Code navigation (`gmem code ...`) is covered by the `graphmem-code-analysis` skill. Never store symbol locations or outlines as memories.

## Store durable engineering context

Use `gmem remember "<text>" --type <type> --importance <0-1>` after work only for verified information likely to help a future task:

- architecture or API decisions and their rationale;
- repository conventions, commands, invariants, and constraints;
- significant resolved failure causes or compatibility requirements;
- stable preferences that affect future implementation work.

Search the topic first; do not store a duplicate of a memory that is still correct. Make the content self-contained, shaped as:

```markdown
**What**: the fact or decision, in one sentence.
**Why**: what motivated it - the bug, the constraint, the user's request.
**Where**: the files, paths, or components affected.
**Learned**: the gotcha or edge case worth knowing next time.
```

Omit `**Why**` when self-evident and `**Learned**` when there is none; a single fact may stay one line. Write in English by default: the default embedding model ranks English best. Use a `--type` from `decision`, `convention`, `constraint`, `incident`, or `observation`. Reserve higher `--importance` for information whose absence is likely to cause a wrong or costly change.

Do not store secrets, credentials, private personal data, unverified speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

Omit `--scope` to write to the current Git repository (shared by its worktrees). Use `--scope global` only for knowledge reusable across repositories, and `--scope repo:/absolute/path/.git` to read or write another repository. Searches include matching global memories.

## Correct or remove memory

`gmem show <id>` confirms a memory's content before `gmem forget <id>`. `forget` permanently deletes one narrative memory and does not remove graph entities or relations. Pass the same `--scope` to `show` that you used to find a memory in another repository.
