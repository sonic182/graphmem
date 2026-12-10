# CLI reference

`gmem` is the CLI over the SQLite memory store. Every command opens the
database at `~/.graphmem` by default; set `GRAPHMEM_HOME` to point at a
different data directory (for example a separate dev store), and put
`config.toml` there to configure embeddings (`[embedding]`, see
[docs/setup.md](setup.md#configuration)) and retrieval tuning (`[retrieval]`, see the
[README](../README.md#configuration)). Run `gmem version` to print the installed
binary version.

Commands that access the store open their own connection. `gmem tui` keeps its connection open until
you quit; press `r` to reload changes made by another process.

## Output and exit codes

`--format text|json` (default `text`, accepted before or after the subcommand)
selects what a command prints on stdout. With `json`, every command that prints
results writes one JSON document on a single line: the same data the text mode
shows, with the field names of the stored records (`memory`, `scopes`,
`entities`, `relations`, `score`, ...). Warnings, progress, and logs always go
to stderr in both modes; commands that carry `warnings` also include them in
the JSON. Errors are a plain-text message on stderr in both formats, plus a non-zero exit code. A closed stdout pipe (`gmem list | head`) ends the command quietly.

| Exit code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | Any other failure (storage, embedding model, `git`, a `gmem code` failure such as an unknown revision or a missing file, `remember --jsonl` with any line not stored, ...) |
| `2` | Invalid request: bad or out-of-range argument, empty content or type, a non-finite or out-of-range importance, an empty relation, malformed or oversized (over 4 MiB) `--json -` payload, an unreadable `--jsonl` file, invalid configuration value (such as `--retrieval-damping 2`), invalid or read-only scope, `flush` without `--yes`, unknown `GRAPHMEM_SOURCE` |
| `3` | A memory or entity was not found, or `gmem server status` found no running server |

`GRAPHMEM_SOURCE=agent` makes `search` and `show` log their recall events with
source `agent` instead of `cli`, so [`gmem health`](#gmem-health) can tell
agent traffic from manual use. Rows logged by the removed MCP server keep
source `mcp`.

## Global options

| Flag | Overrides | Notes |
| --- | --- | --- |
| `--format <text\|json>` | | Output format, see above. |
| `--embedding-batch-size <n>` | `GRAPHMEM_EMBEDDING_BATCH_SIZE`, then `[embedding] batch_size` | Texts per embedding model call. Defaults to 1 on CPU, 16 on CUDA. Must be at least 1. |
| `--retrieval-seed-top-k <n>` | `GRAPHMEM_RETRIEVAL_SEED_TOP_K`, then `[retrieval] seed_top_k` | Memories kept as PageRank seeds. Must be at least 1. |
| `--retrieval-seed-temperature <f>` | `GRAPHMEM_RETRIEVAL_SEED_TEMPERATURE`, then `[retrieval] seed_temperature` | Softmax temperature over the top-k seeds; lower sharpens. Must be in `(0, 1]`. |
| `--retrieval-memory-seed-weight <f>` | `GRAPHMEM_RETRIEVAL_MEMORY_SEED_WEIGHT`, then `[retrieval] memory_seed_weight` | Share of seed mass kept on memories vs. the graph. Must be in `[0, 1]`. |
| `--retrieval-entity-anchor-weight <f>` | `GRAPHMEM_RETRIEVAL_ENTITY_ANCHOR_WEIGHT`, then `[retrieval] entity_anchor_weight` | Boost for entities named in the query. Must be in `[0, 1]`. |
| `--retrieval-damping <f>` | `GRAPHMEM_RETRIEVAL_DAMPING`, then `[retrieval] damping` | Personalized PageRank damping. Must be in `(0, 1)`. |

All six are accepted before or after the subcommand. Resolution is **per field**, highest priority first:

```
environment variable  >  command-line flag  >  config.toml  >  built-in default
```

So `--retrieval-damping 0.7` wins over `[retrieval] damping` in
`config.toml`, but `GRAPHMEM_RETRIEVAL_DAMPING=0.9` in the environment wins
over both. `--help` shows the same overrides column. Values from every
source are validated the same way, so an out-of-range flag is rejected
before recall runs.

## `gmem remember <content>`

Store a new narrative memory.

| Flag | Default | Notes |
| --- | --- | --- |
| `--type <memory_type>` | `observation` | Free-text category, e.g. `decision`, `convention`, `constraint`. |
| `--importance <0.0-1.0>` | `0.0` | How costly it would be for a future task to miss this. |
| `--scope <scope>` (repeatable) | the current repo scope, or `global` outside a repo | Only the current repository and `global` may be attached. Foreign scopes reject the entire call. |
| `--entity <kind:name>` (repeatable) | none | Entities attached to the memory for graph-assisted recall. |
| `--json -` | | Read the whole memory from stdin instead of flags and `<content>`. |
| `--jsonl <FILE\|->` | | Store many memories, one JSON object per line, from a file or stdin; see [Bulk loading](#bulk-loading). Cannot be combined with `<content>`, `--json -` or the memory flags. |

`--json -` takes `{"content", "memory_type" (or "type"), "importance",
"scopes", "entities": [{"kind", "name"}], "relations": [{"source": {"kind",
"name"}, "relation", "target": {"kind", "name"}, "metadata"}]}`; only `content`
is required, and unknown fields are rejected. Relations are only available
this way. Relation endpoints are stored as entities and linked to the memory.

When embeddings are enabled, the memory's vector is computed and stored in
the same transaction as the memory, loading the model on first use. If the
model cannot load or embed, the command exits non-zero and nothing is stored.

Prints `remembered: <id>`; with `--format json`, the stored memory, its scopes,
and any embedding warnings.

```sh
gmem remember "Use cargo nextest for integration tests" \
  --type convention --importance 0.7 --entity tool:nextest
echo '{"content": "Billing reads sessions", "relations": [{"source": {"kind": "service", "name": "billing"}, "relation": "reads", "target": {"kind": "database", "name": "sessions"}}]}' \
  | gmem remember --json -
```

### Bulk loading

`gmem remember --jsonl chunks.jsonl` (or `--jsonl -` for stdin) loads a corpus
in one process. Each non-blank line is a JSON object in the shape `--json -`
takes (blank lines are skipped, malformed ones are reported); the memory flags
and `<content>` do not apply. Memories are validated, then written in batches of
256: a batch embeds all its texts (memories, and the new entities and relations
they bring, each distinct text once) in one model call before any transaction
opens, then stores them in transactions of 32 so the database write lock is
held only briefly. Each memory still commits with its vectors or not at all,
and a memory that cannot be stored or embedded does not stop the others. If
the model keeps failing, the rest of the batch is reported without trying each
one.

Text output is `stored N, failed M` on stdout and one `line <n>: <error>` per
failure on stderr, where `n` is the 1-based line of the input. With
`--format json` stdout is one JSON object per input line instead (blank lines
have none): `{"line": n, "id": <id>}` or `{"line": n, "error": "..."}`. The exit
code is `0` when every line was stored and `1` when any failed, so a load can be
repeated with only the failed lines. If a transaction fails (for example
another writer held the database lock for longer than 30 seconds), every line
of it is reported and none of it is stored.

One `--jsonl` process loads the model once, so a running
[`gmem server`](#gmem-server) does not speed it up; it only helps loops that
start one `gmem remember` per memory. `--embedding-batch-size` sets the texts
per model call; on CPU the default of 1 is as fast as larger values, so the
speed is the model's. Several `--jsonl` processes can load different files into
one store at once.

```sh
gmem remember --jsonl chunks.jsonl --format json > loaded.jsonl
```

## `gmem update <id>`

Revise a memory in place; fields you leave out keep their stored value.

| Flag | Notes |
| --- | --- |
| `--content <text>` | Replacement text. Changed content is re-embedded in the same transaction. |
| `--type <memory_type>` | Replacement category. |
| `--importance <0.0-1.0>` | Replacement importance. |
| `--scope <scope>` (repeatable) | Scopes to find the memory in, as for `gmem forget`. Scopes cannot be changed. |
| `--json -` | Read the fields from stdin in the shape `gmem show --format json` prints (`{"memory": {"content", "memory_type", "importance"}}`; other fields are ignored), so a shown memory can be edited and written back. Flags override it. |

Exits with `2` when nothing is given to change or the payload's `memory.id` is a different memory, and `3` when the memory does not
exist. Only a memory whose scopes are all the current repository or `global`
can be updated. Prints `updated: <id>`.

## `gmem relate <source> <relation> <target>`

Store a directed relation between two entities in the unscoped graph, creating
the entities if needed. `source` and `target` are `kind:name`; `--metadata
<text>` attaches free text. Prints `related: kind:name -relation-> kind:name`.
Relating the same triple again returns the existing relation.

## `gmem list`

List memories, newest first, no ranking.

| Flag | Default |
| --- | --- |
| `--scope <scope>` (repeatable) | current repository + `global` |
| `--type <memory_type>` | all types; matched ignoring case |
| `--limit <n>` | `50` (1-100) |
| `--offset <n>` | `0` |

Explicit scopes select those projects plus `global`, without adding the current
repository. Checkout roots and common Git directories resolve to the same scope.

Output: one line per memory, tab-separated `id`, `memory_type`, `content`. With
`--format json`: `{"memories": [...], "next_offset": n | null}`, each memory
flat (the memory fields plus `scopes` and `entities`, not the nested `show`
shape that `gmem update --json -` reads); pass `next_offset` as `--offset` for the next
page.

## `gmem show <id>`

Print one memory's full detail (id, type, importance, timestamps, scopes,
entities as `kind:name`, the relations between them, content). Edges are not
owned by a memory, so a relation between two of its entities may have been
stored with another memory. A successful `show` updates `last_accessed_at` and
increments `access_count`; `list` does not. Exits non-zero with `memory not found` if the
id doesn't exist or belongs to an unselected project (exit code `3`). Repeat `--scope <scope>`
to read another project's memory; global memories are always included. Without
that flag, only the current repository plus global is selected. With
`--format json` it prints `{"memory", "scopes", "entities", "relations"}`; the
`memory` object is what `gmem update --json -` reads back.

## `gmem tokens [TEXT]`

Count tokens with the active embedding model's own tokenizer, read from the
local model cache (`config.json` and `tokenizer.json`; no weights, no network).
It fails with `not cached` until a first embedding call has downloaded the
model, and when embeddings are disabled. The count includes the special tokens
and is taken before truncation, so a count above the limit is exactly an input
the embedder truncates and the `warnings` field reports.

| Form | Output (tab-separated) |
| --- | --- |
| `gmem tokens TEXT` (or text on stdin) | `tokens`, `limit` |
| `gmem tokens --id <id>` | `id`, `tokens`, `limit` |
| `gmem tokens --over-limit` | one `id`, `tokens`, `limit` line per memory over the limit, newest first |

`--id` and `--over-limit` take `--scope <scope>` (repeatable) like `gmem list`:
without it, the current repository plus `global`. `limit` is the model's
`max_position_embeddings`, capped at 2048, or `-` if the model states none.

## `gmem search <query>`

Semantic recall (embeddings + graph context via Personalized PageRank). If
embeddings are disabled, or the model fails to load, it reports the failure
on stderr and falls back to SQLite FTS5 lexical ranking. `--lexical` forces
that ranking without loading the model: words, `"quoted phrases"`, and `prefix*`
terms match if any of them does, ranked by BM25, and an uppercase `AND`, `OR`,
`NOT`, or `NEAR` switches to exact FTS5 syntax.
Each returned result updates `last_accessed_at` and increments `access_count`.
Every search, including one that returns nothing, is also written to the recall
log that [`gmem health`](#gmem-health) reads.

| Flag | Default | Notes |
| --- | --- | --- |
| `--scope <scope>` (repeatable) | current repository + `global` | Explicit scopes replace the project selection, but still include `global`. Reads do not change the destination of later writes. |
| `--type <memory_type>` | all types | Narrows the candidates before ranking; matched ignoring case. |
| `--lexical` | off | Rank with SQLite FTS5 instead of embeddings. |
| `--limit <n>` | `10` | 1-100 |

Output: one line per result, tab-separated `score`, `id`, `memory_type`,
`content`. With `--format json`: `{"results": [{"memory", "score"}], "warnings":
[...]}`.

## `gmem graph <kind> <name>`

Inspect the unscoped entity graph around one entity (does not search
narrative memories).

| Flag | Default | Range |
| --- | --- | --- |
| `--direction <incoming\|outgoing\|both>` | `both` | |
| `--max-depth <n>` | `1` | 1-3 |
| `--limit <n>` | `25` | 1-100 |

Output: first line is the entity (`kind`, `name`, `canonical_name`), then one
line per hop per path (`depth`, `direction`, `relation`, `entity kind`,
`entity name`), paths separated by blank lines. With `--format json`:
`{"entity", "paths": [{"hops": [{"entity", "edge", "direction"}]}]}`. Exits
with `3` if the entity does not exist.

## `gmem forget <id>`

Permanently delete one memory. Prints `forgot: <id>`. Exits with `3` and
`memory not found` if the id doesn't exist. `--scope <scope>` (repeatable)
selects the scopes to find it in, as for `gmem show`. Only memories whose
scopes are all current-repository or `global` may be deleted. A known foreign id, including a
memory shared with global, produces a clear read-only-scope error without changes.

## `gmem tui`

Browse memories and unscoped graph nodes in an interactive terminal. The
memory list shows the current repository plus global, as `gmem list` does. The graph pane shows each
node's incoming and outgoing relations, up to 100 per node. Memory details
render common Markdown formatting with terminal colors.

| Key | Action |
| --- | --- |
| `Tab` | Switch between memories and graph nodes |
| `j` / `k`, arrow keys | Move through the list |
| `PageUp` / `PageDown` | Scroll the detail pane |
| `/` | Filter memories by text or type as you type; `Enter` keeps the filter, `Esc` restores the previous filter, `Ctrl-U` clears it |
| `e` | Edit the selected memory's text with `$VISUAL`, then `$EDITOR` |
| `d` | Ask to delete the selected memory or graph node; `y` confirms, `n` or `Esc` cancels |
| `r` | Reload both lists |
| `q` | Quit |

Deleting a graph node also removes its edges and links to memories, but keeps
the memories. Editing preserves a memory's type and importance. The editor
command may include arguments and runs through a POSIX shell.

## `gmem flush`

Delete **everything** — all memories, scopes, entities, and edges in the
active data directory, provided every memory is writable from the current
repository. If any memory belongs to a foreign scope (including shared memories),
the entire operation is refused without deletion. Requires `--yes`; without it,
exits non-zero with `refusing to flush; rerun with --yes` (exit code `2`). There is no undo.

## `gmem scopes`

List the stored scopes plus the current scope and `global`, even when empty:
one line per scope, tab-separated `name`, `current` or `-`, and `writable` or
`read-only`. With `--format json`: `{"current_scope", "scopes": [{"name",
"is_current", "writable"}]}`.

## `gmem stats`

Totals for the store: `memories`, `scopes`, `entities`, and `edges`, one
`name: count` line each (`--format json`: an object). Read-only.

## `gmem reembed`

Eagerly recompute every memory, entity, and edge embedding under the
currently configured model, across **every** scope in the store (not just
the current repo + global). This is the migration command for switching
embedding models.

**Why it's needed:** embeddings otherwise only get (re)computed lazily, as a
side effect of whatever `remember`/`relate`/`recall` happens to touch.
`recall`/`search` re-embeds every entity and edge on every call (both are
unscoped), but for memories it only visits the scopes it was asked about —
so after changing `model`, a memory in a `repo:` scope nobody queries stays
embedded under the old model indefinitely. Worse, `search`/`recall` treats a
failed embed as soft failure and silently falls back to lexical ranking, so
a broken model swap can go unnoticed. `gmem reembed` fails loudly instead
(see below) and reaches the whole store in one explicit pass.

**There is no vector conversion** — different models produce incompatible
vector spaces, so "migrate" always means *recompute*, never *convert*. Each
embedding row is looked up and stored keyed by `(model, revision)`
(`memory_id`/`entity_id`/`edge_id` is the primary key, `model`/`revision`
are plain columns updated in place — see `src/infrastructure/sqlite.rs`), so
switching models just overwrites the row for that id; nothing needs
deleting first.

**Batched**: records are embedded `--embedding-batch-size` at a time. If a
batch fails, its records are retried one by one so each failure is still
reported individually. Progress goes to stderr: first a message before loading
(or downloading) the model, then `memories: 20/100 processed`, followed by
entities and edges. There is no percentage for model download; progress is
reported at the start and end of each type, and otherwise at most once every
two seconds. Counts include items already cached and items whose embedding
failed; the final summary on stdout and any failures retain their existing
format.

**Idempotent and safe to re-run**: every item is cache-checked against
`(model, revision)` before being recomputed, so re-running `gmem reembed`
after the store is already current costs one `SELECT` per row, not a
recompute.

**Fails loudly, on purpose** — unlike `search`, it does not fall back to
lexical ranking. If `[embedding] enabled = false` (or
`GRAPHMEM_EMBEDDINGS=off`), it exits non-zero with `embeddings are
disabled; set [embedding] enabled = true (or unset GRAPHMEM_EMBEDDINGS) to
reembed`. If the configured model fails to download or load, it exits
non-zero with that error instead of silently doing nothing.

**One failing record never blocks the rest of the store**: `reembed` still
visits every memory, entity, and edge even if some individual record fails
to embed. Each failure is printed with the record's kind and id, and the
command exits with `1` if any occurred (with `--format json` the stats object
is still printed on stdout first), but every other record still gets
migrated in the same pass — re-run `gmem reembed` afterward and only the
still-failing records are retried (everything else is already current and
skipped per the idempotency check above).

**Typical migration**, after selecting the persistent model in `config.toml`
(the default is `sentence-transformers/msmarco-MiniLM-L6-cos-v5`):

```sh
gmem reembed
# reembedded 14 memories, 16 entities, 7 edges under the current embedding model
```

If some records fail:

```sh
gmem reembed
# reembedded 13 memories, 16 entities, 7 edges under the current embedding model
# 1 item(s) failed to reembed:
#   memory 42: model inference failed: ...
```

Note that `revision` in the cache key doesn't include the compute backend
(CPU/CUDA) — switching `backend` alone does not invalidate existing
embeddings (correctly: the resulting vector is expected to be
device-independent), so `gmem reembed` after only a `backend` change is a
near-instant no-op, not a recompute.

This is a one-shot maintenance action taken after a config change.

## `gmem health`

Report how much of the memory store is used and how much has gone stale. It
reads the store only: it never loads the embedding model and writes nothing.

| Flag | Default | Notes |
| --- | --- | --- |
| `--idle-days <n>` | `30` | A memory is idle when it is at least this many days old and has not been accessed within that window. |

The report has three parts:

- **Totals**: memories that were never accessed (`access_count` is 0) and idle
  memories, overall and per `memory_type`.
- **Recall log**: events recorded since schema version 2, grouped by `source`
  (`cli`, `agent` when `GRAPHMEM_SOURCE=agent`, or `mcp` for rows logged by older versions) and `kind` (`search` or `inspect`), with how many searches
  returned nothing and how many distinct memories were returned at least once.
  Events are recorded from the upgrade on, so older recalls are not counted.
- **Stale paths**: memories whose `**Where**` section cites a file or directory
  that is not in the memory's checkout. A path matches when the checkout
  contains it, or when a tracked or untracked file ends with it, so shorthand
  such as `release.yml` resolves. It is a list to review, not a verdict: the
  file may exist only on another branch, or the memory may be attached to a
  nested repository while its paths point at the parent. Memories without a
  checkout on disk (global ones, or a repository that moved) are counted as not
  checkable.

`access_count` counts every returned result and every `show`, so it measures
retrieval, not usefulness.

## `gmem doctor`

Print the resolved database path and a health status line. Currently a
fixed `status: healthy` if the database opened at all — there is no deeper
check yet. `gmem stats` prints the store counts.

## `gmem server`

An optional resident process that computes embeddings, so a command does not
reload the model each time. Commands that embed (`remember`, `search`,
`update`, `relate`, `reembed`) use a running server automatically and load the
model themselves otherwise (see [Using the server](#using-the-server)). The
server holds no data; the
database, scopes, locks and the code index stay in the calling process. Output
is plain text (`--format` is ignored). On Linux and macOS the server listens
on a Unix domain socket; on Windows it listens on TCP at 127.0.0.1 (an
ephemeral port) and requires a token (see [Files and transport](#files-and-transport)).

| Command | Effect |
| --- | --- |
| `gmem server start` | Starts the server detached and waits (up to 10 s) until it answers. Already running and usable by this configuration: prints `already running: ...` and exits 0. Running with a different model, revision, backend or gmem version, which commands would refuse to use: exits 1, asking for `restart`. Other changed settings (batch size, cache directory) are not compared and need `restart`. Exits 2 when embeddings are disabled. |
| `gmem server stop` | Asks the server to shut down and waits for it to remove its files; sends SIGTERM if it does not (on Windows it only reports the pid, see below). Exits 0 when nothing runs. |
| `gmem server restart` | `stop`, then `start`. This is how a changed model or `config.toml` takes effect. |
| `gmem server status` | Prints pid, transport, endpoint, model, backend, dimensions, uptime and idle seconds; exit 3 if no server runs. |
| `gmem server run` | Runs in the foreground (systemd, launchd, debugging); stops on SIGTERM or Ctrl-C (also when its console closes, on Windows). Fails if a server already runs. |

### Files and transport

Files in `$GRAPHMEM_HOME` (default `~/.graphmem`): `server.json`, `server.sock`
(Unix domain socket, Linux and macOS only), `server.lock`, and `server.log`,
which receives the detached server's stdout and stderr. On Unix the data
directory is made `0700` and `server.json` and the socket `0600`.

`server.json` is written (to a temporary file that is renamed into place) once
the server listens, and removed when it exits. Commands read it to find the
server; it is trusted only after the server it names answers a `hello`, so a
dead pid or a refused connection is a stale server and `start` replaces its
files. There is no `server.pid`.

```json
{
  "pid": 4242,
  "protocol": 1,
  "version": "0.19.0",
  "transport": "tcp",
  "endpoint": "127.0.0.1:50321",
  "token": "<64 hex characters>",
  "started_at": 1796909615
}
```

`transport` is `unix` (`endpoint` is the socket path, no `token`) or `tcp`
(`endpoint` is `127.0.0.1:<port>`; `token` is 32 random bytes from the
operating system, new for every server start); `started_at` is seconds since
the Unix epoch. The token is the credential for the TCP transport, so keep the
file private: `status` never prints it.

On Windows the transport is TCP on 127.0.0.1 with an ephemeral port. The first
request on every connection must be a `hello` carrying the token
(`{"op":"hello","token":"..."}`); it is compared in constant time, and a
missing or wrong token gets an error frame and the connection is closed. Until
the token is accepted a connection has about 1 second and 4 KiB per frame. The
`gmem` client sends it on its own. Unix connections need no token (the socket
is `0600`), and a token sent there is ignored. `GRAPHMEM_SERVER_TRANSPORT=tcp`
makes a Unix server listen on TCP as well, so the token path can be tested on
Linux and macOS; it is a testing knob, not a supported setting.

On Windows `start` runs the server detached (no console window, no Ctrl-C from
the parent's console) and `stop` uses the `shutdown` request. Windows has no
signal to ask a process to stop, and gmem does not kill a process it could not
talk to: if the server does not answer, `stop` reports its pid and suggests
`taskkill /PID <pid>`. A server that crashed leaves a `server.json` whose port
refuses connections; Windows can take a few seconds to report that, after which
the files are replaced like any stale server's. A `server.json` that cannot be
parsed is treated as stale only when the pid in it is not a live gmem server;
otherwise the commands report it as unreadable and delete nothing.

The server reads its model and backend from the same environment variables and
`config.toml` as other commands; `start` passes `--embedding-batch-size` on to
the server. A Unix socket path must fit the operating system's limit (about
100 bytes), so keep `GRAPHMEM_HOME` short there; `start` and `run` fail with a
clear message otherwise. A relative `GRAPHMEM_HOME` is resolved against the
working directory of the command.

The server loads the model on the first `embed` request, not at startup, and
keeps it until it exits. `hello` therefore reports the configured model without
loading weights: `dimensions` is unknown until the first `embed`, and the token
limit is read from the cached `config.json` (unknown while it is not cached).
After 5 minutes without an `embed` or `ping` the server exits and removes its
files. `GRAPHMEM_SERVER_IDLE_SECS` overrides that for tests; it is not a
supported setting.

### Using the server

A command uses the server only when `server.json` exists in `$GRAPHMEM_HOME`,
embeddings are enabled, and the server's `hello` matches this binary: the same
protocol, gmem version, backend (`cpu`, `cuda` or `auto`), model and revision.
Otherwise it loads the model in-process. Vectors travel as JSON that round-trips
`f32` exactly and the server runs the same embedder, so with matching settings
the results are the same either way; settings that are not compared still
belong to whoever computes the vectors, and with a server the server's batch
size applies (`--embedding-batch-size` and `GRAPHMEM_EMBEDDING_BATCH_SIZE` are
ignored by the client). No `server.json`, or a stale one, means the in-process path
without any message.

`remember` and `update` embed before they open their database transaction, so
a slow or stalled server never holds the database write lock. Concurrent
writers (such as parallel `remember` processes) queue for
the write lock for up to 30 seconds instead of failing with `database is locked`.

- **Mismatch** (another backend, model, revision or gmem version): the command
  embeds in-process and prints one warning naming both sides and suggesting
  `gmem server restart`.
- **Lost server** (it hung up, exited or timed out after being used): the
  request is retried once on a new connection, which is checked again with
  `hello`. A server that is gone (no `server.json`, or refusing) is silent; any other
  failure prints one warning.
- **Server-side embed error** (model not cached, server busy, embeddings
  disabled in its configuration): one warning; the in-process model then fails
  or succeeds exactly as it would without a server.
- A request too large for one frame is embedded in-process for that call only.

After any of these a long-lived process (the TUI, `gmem mcp`) embeds in-process
for 30 seconds and then looks for the server again, so a server that idle-exited
or was restarted is picked up without restarting the process. An identical
warning is printed once until the server works again.

Warnings appear on stderr (and in the `warnings` array of `--format json`
results) for the commands that report warnings: `remember`, `update` and
`search`. The server's truncation warnings are reported the same way as the
in-process ones. A request waits up to 10 minutes for a server that has not yet reported its
vector size (its model may still be loading); once it has, a request that
takes longer than 30 seconds plus 2 per text counts as a stalled server and
falls back. Replies with empty vectors, vectors of different lengths, or of a
length other than the reported one are not trusted and fall back the same way.

A process picks the server once, when it first needs the model: one that starts
while no `server.json` exists embeds in-process for its whole life, even if a
server starts later (start the server first, or restart the process). The
back-off above only applies to processes that began with a server.

`GRAPHMEM_SERVER=off` never contacts the server (for tests, evaluation and
debugging). Any other value, or none, means automatic use. The server is never
started automatically.

Protocol (version 1): each message is a frame of a big-endian `u32` byte
length and a JSON document, at most 8 MiB in either direction. Requests carry
`"protocol": 1` and an `"op"`:

| Request | Response |
| --- | --- |
| `{"op":"hello","token"?}` | `{"type":"hello","protocol","version","pid","model","revision","backend","dimensions","token_limit","uptime_secs","idle_secs"}` |
| `{"op":"embed","kind":"query"\|"document","texts":[...]}` | `{"type":"embedded","vectors":[[...]],"warnings":[...]}` |
| `{"op":"ping"}` | `{"type":"pong"}` |
| `{"op":"shutdown"}` | `{"type":"shutting_down"}` |

A bad frame, an unknown op, or an unsupported protocol version gets
`{"type":"error","message"}` and the server closes that connection but keeps
running; a failed `embed` gets the same error and leaves the connection open.
Inference is serialized (one model, one lock) and each connection has its own
thread. At most 16 connections may use every op; 4 more are accepted for
`hello`, `ping` and `shutdown` only (`embed` there answers "server busy"), so a
busy server can still be inspected and stopped, and further connections get a
"server busy" error frame. A request carries at most 256 texts, and one whose
reply could not fit in 8 MiB (estimated from the model's dimensions, 1536
until they are known) is refused before any work is done: clients split larger
batches.

Clients must expect disconnects. A connection that sends nothing for 5 seconds
is closed, a frame must arrive within 10 seconds of its first byte, and the
whole server exits after 5 idle minutes, so a client reconnects (and may
`start` the server again) instead of holding a connection. After `shutdown`
or SIGTERM the server answers new requests on open connections with an error
and finishes requests already running for up to 5 seconds.

## `gmem code`

Only in binaries built with `--features code`. Disabled by `[code] enabled =
false` in `config.toml` or `GRAPHMEM_CODE=off`. It works on the Git checkout
containing the current directory; each linked worktree is indexed separately
into `$GRAPHMEM_HOME/code-v{N}.sqlite` (`N` is the schema/extractor version),
which can be deleted and rebuilt at any time. Different index versions use
separate files. Older caches, including legacy `code.sqlite`, are left untouched;
delete them only when no older binary uses them.

`--root <DIR>` (before or after the subcommand) selects the checkout, or any
directory inside it, instead of the current directory; `gmem code index [PATH]`
prefers `PATH`. `outline` and `imports` take `--offset <n>` and `--limit <n>`
(default: everything) and end with `next_offset <n> of <total>` when more
remain; `diff` takes `--limit <n>` changed files. With `--format json`,
`outline` and `imports` print `{"path", "language", "coverage", "symbols":
[{"depth", "name", "kind", "start", "end", "signature", ...}], "total",
"next_offset"}` (a symbol's `parent` indexes the file's full outline, so with `--depth`, `--offset`, or `--limit` it can name a symbol that is not on the page; use `depth`), `find` prints `{"hits": [{"path", "language", "freshness",
"parent", "symbol"}], "total", "truncated"}`, `diff` prints `{"base", "head",
"files": [{"path", "old_path", "status", "coverage", "symbols": [{"change",
"symbol"}]}], "skipped", "total"}`, and `index` prints its counts.

- `gmem code index [PATH]` indexes the tracked and untracked, non-ignored
  source files of the checkout containing `PATH` (default: the current
  directory). Unchanged files are skipped by size and modification time, and
  files that disappeared are removed. Changed files are parsed in parallel by
  `[code] index_threads` threads (`"auto"` by default: the CPUs available to
  the process; also `GRAPHMEM_CODE_INDEX_THREADS`). Symlinks, binary files, `*.min.js`, files over 1 MiB, and anything
  past the first `[code] max_files` source files (default 20,000; also
  `GRAPHMEM_CODE_MAX_FILES`) are not indexed. Progress goes to stderr.
- `gmem code outline <FILE> [--depth N]` prints `path`, language, and coverage, then one
  line per symbol as `start-end<TAB>kind name`, indented by nesting, followed
  by a tab and the symbol's first source line when that shows parameters,
  types, or values the name does not. The file is re-indexed first if it
  changed.
- `gmem code imports <FILE>` prints `path`, language, and coverage, then one
  `start-end<TAB>name` line per declared import. The file is re-indexed first
  if it changed. Imports are reported as written (quotes included where the
  language has them), cut at 160 characters, and not resolved to files. Only
  import forms the parser recognises are listed, even when coverage is
  `complete`. Listed forms include Rust `use` and `extern crate`;
  JavaScript/TypeScript `import`, `export ... from`, `require()`, `import()`,
  and `import x = require()`; Ruby `require`, `require_relative`, and `load`;
  PHP `use`, `require`, and `include` (with `_once`); Bash `source` and `.`.
  Use text search for loading through other APIs. Imports nested in functions
  or modules are listed without their scope.
- `gmem code diff <BASE> [HEAD]` (HEAD defaults to `HEAD`) compares the merge
  base of `BASE` and `HEAD` with `HEAD`, as a pull request does, without the
  index: it prints one `path<TAB>status` line per changed file, then
  `  <+|-|~> start-end<TAB>kind name` for each symbol added, removed, or
  modified. It is structural: a renamed symbol is one removal plus one
  addition, and an edit inside a nested symbol is reported on that symbol
  only. Files that are skipped, or whose coverage is `partial`, need `git diff`.
  `--limit <n>` caps the changed files.
- `gmem code find <QUERY> [--kind KIND] [--limit N]` refreshes the index, then
  prints `path:start-end<TAB>kind name` for each match, followed by
  tab-separated `in <parent>` when it is nested, `stale` or `missing` when the
  file changed during the read, and the signature under the same rule as
  `outline`: exact names first, then names ending in `.QUERY` and, with
  `--kind import`, imports ending in `/QUERY`, then prefixes. Imports and
  template usages (`import`, `component`, `slot`, `expression`) appear only
  with `--kind`. When more matches exist than
  `--limit`, a last line says `N of TOTAL matches; raise limit for more`.

```sh
gmem code index
gmem code outline lib/demo_web/components/core_components.ex
# lib/demo_web/components/core_components.ex	elixir	complete
# 1-40	module DemoWeb.CoreComponents
# 8-15	  function flash/1	def flash(assigns) do
# 11-11	    component .icon	<.icon name="hero-x-mark" />
gmem code find flash
# lib/demo_web/components/core_components.ex:8-15	function flash/1	in DemoWeb.CoreComponents	def flash(assigns) do
```
