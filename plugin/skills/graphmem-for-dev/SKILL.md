---
name: graphmem-for-dev
description: Recalls and stores durable project knowledge with the Graphmem (gmem) CLI - past decisions and their rationale, repository conventions, invariants and constraints, resolved failure causes, and relationships between components, crates and services. Use at the start of a coding, debugging, refactoring, review, planning or maintenance task to recover context that is not in the code, and afterwards to record what the next session would otherwise have to work out again. Also use when the user asks what was decided before, why something is the way it is, or to remember, revise, or forget a project fact, and whenever the gmem search, remember, update, relate, show, list, graph or forget commands are in play.
compatibility: Requires the gmem binary on PATH.
---

# Graphmem for software development

Use this skill when `gmem` is installed and a coding, debugging, review, planning, or maintenance task could benefit from durable project context. Do not use it for ordinary questions that have no future project value.

Graphmem has two stores: scoped narrative memory (`search`, `remember`, `update`, `show`, `list`, `forget`) and an unscoped entity graph (`relate`, `graph`). `search` ranks over both: it scores memories by meaning, scores the entities and relations the query matches, and propagates rank along graph edges.

Everything runs through the `gmem` CLI. Ask for `--format json` when you parse the output (a global flag; errors stay plain text on stderr). Set `GRAPHMEM_SOURCE=agent` on `search` and `show` so the recall is logged as agent use rather than manual use.

## Recall

Before investigating or changing code for every substantive task, run once:

```sh
GRAPHMEM_SOURCE=agent gmem search "<query>" --limit 5 --format json
```

Use a concise query with the concrete component, symbol, error, or decision. Natural language and paraphrases work. Skip this only for direct no-code or logistical requests, or when `gmem` is unavailable.

The result is `{"results": [{"memory": {"id", "content", "memory_type", "importance", ...}, "score"}], "warnings": [...]}`. Read it critically. `search` always returns its best candidates, even when the store holds nothing relevant, and scores are relative within one query. Treat a result whose score is far below the top one, or whose content does not address the task, as "nothing known" and continue from the code. Show `warnings` (for example an embedding fallback) to the user only when they change how far to trust the result.

Do not repeat the same search within a task. To narrow it, add `--type decision` (or another type); add `--lexical` to match exact tokens such as an identifier or error string without the embedding model. Other reads:

- `GRAPHMEM_SOURCE=agent gmem show <id> --format json` prints one memory with its entities and relations.
- `gmem list --limit 20 --offset 0 --format json` pages through stored memories, newest first (`next_offset` is null on the last page).
- `gmem graph <kind> <name> --direction both --max-depth 2 --format json` inspects the entity graph around one entity (exit code 3 if it does not exist).
- `gmem scopes --format json` lists the scopes you can read and whether each is writable.

Code navigation (`gmem code ...`) is covered by the `graphmem-code-analysis` skill. Never store symbol locations or outlines as memories.

## Store durable engineering context

Use `gmem remember` after work only for verified information likely to help a future task:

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

Omit `**Why**` when self-evident and `**Learned**` when there is none; a single fact may stay one line. Write in English by default: the default embedding model ranks English best. Use a `--type` from `decision`, `convention`, `constraint`, `incident`, or `observation`. Reserve higher `--importance` (0 to 1) for information whose absence is likely to cause a wrong or costly change.

```sh
gmem remember "<text>" --type decision --importance 0.7 \
  --entity crate:graphmem --entity tool:nextest
```

`--entity kind:name` (repeatable) attaches the entities the memory is about; they make it reachable from graph-assisted recall. Reuse the kind and name already in the store (`gmem graph` or an earlier `show`) so one entity does not split into spellings. Add relations between entities with the same call, passing the whole memory as JSON on stdin (relations are only available this way):

```sh
gmem remember --json - <<'JSON'
{"content": "**What**: billing reads the sessions table...",
 "memory_type": "decision", "importance": 0.6,
 "entities": [{"kind": "service", "name": "billing"}],
 "relations": [{"source": {"kind": "service", "name": "billing"},
                "relation": "reads",
                "target": {"kind": "database", "name": "sessions"}}]}
JSON
```

To link entities without a new memory, use `gmem relate service:billing reads database:sessions` (optional `--metadata <text>`). Relating the same triple again returns the existing relation. Relations are unscoped, so keep them factual and verified.

Do not store secrets, credentials, private personal data, unverified speculation, temporary progress updates, raw debugging output, or source code that can be read from the repository.

Omit `--scope` to write to the current Git repository (shared by its worktrees). Use `--scope global` only for knowledge reusable across repositories, and `--scope repo:/absolute/path/.git` to read or write another repository. Searches include matching global memories. Only the current repository and `global` are writable; a foreign scope exits with code 2.

## Correct or remove memory

A memory that is stale or incomplete is revised in place, so its id, entities and relations stay:

```sh
gmem update <id> --content "<full replacement text>" --importance 0.7
```

Fields you leave out keep their stored value; `--type` replaces the category. Scopes cannot be changed. Changed content is re-embedded in the same transaction. To rewrite a long memory, read it with `gmem show <id> --format json`, edit the `memory.content` field, and pipe the JSON back with `gmem update <id> --json -`.

`gmem show <id>` confirms a memory's content before `gmem forget <id>`. `forget` permanently deletes one narrative memory and does not remove graph entities or relations. Pass the same `--scope` to `show`, `update` and `forget` that you used to find a memory in another repository. Exit code 3 means the id does not exist in the selected scopes.

## Slow recalls

Each `gmem` call loads the embedding model unless the user runs the optional server (`gmem server start`, a user decision; do not start it yourself). To check, run `gmem server status` (exit 3 means none is running). `GRAPHMEM_SERVER=off` makes a command ignore the server, which isolates server problems when debugging.
