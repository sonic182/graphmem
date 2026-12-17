# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.20.0] - 2026-12-17

### Changed

- Updated `tree-sitter-agentica` to 0.12.0. Agentica outlines now parse
  `@...` attributes on structs and functions (keeping the range from the
  attribute line while starting the signature at `struct` or `def`),
  `host module` blocks as namespaces, and `comptime for` / `comptime if`
  blocks, and the code index is rebuilt once.

## [0.19.0] - 2026-12-14

First stable release of the 0.19 line. It has no changes since 0.19.0-beta.3;
it collects the changes of the three prereleases below, and compared with
0.18.0 these are the main ones:

- `gmem` is CLI-only (the MCP server is removed), and the release binary is
  smaller.
- `gmem server` is an optional embedding server that keeps the model loaded
  between commands, on Unix sockets and, on Windows, on TCP with a token.
- `gmem remember --jsonl` loads memories in bulk, and parallel writers no
  longer fail with `database is locked`.
- `--format json` on every command that prints results, plus `gmem update`,
  `gmem relate`, and `gmem stats`.
- Tagged releases publish to npm with trusted publishing: `latest` for stable
  releases.

## [0.19.0-beta.3] - 2026-12-13

### Changed

- Tagged releases now publish to npm using trusted publishing after the GitHub
  Release is available. Prereleases use `beta` and stable releases use `latest`.

## [0.19.0-beta.2] - 2026-12-10

This is a prerelease. The embedding server now works on Windows (TCP and a
token) and is described by `server.json`; `gmem remember --jsonl` loads
memories in bulk; parallel writers no longer fail with `database is locked`.

### Added

- `gmem server` and the embedding server client now work on Windows: the server
  listens on TCP at 127.0.0.1 (ephemeral port) and requires a random token in
  the first `hello` of each connection. Linux and macOS keep the Unix domain
  socket.
- `gmem remember --jsonl <FILE|->` loads many memories at once, one JSON object
  per line in the `--json -` shape. Memories are embedded in batches and stored
  in transactions of 32, each memory with its vectors or not at all; a line that
  fails is reported with its number and the rest are kept (exit 1 if any failed).
  See [docs/cli.md](docs/cli.md#bulk-loading).

### Changed

- A running embedding server is described by `$GRAPHMEM_HOME/server.json`
  (pid, protocol, version, transport, endpoint, token for TCP, start time)
  instead of `server.pid`; see [docs/cli.md](docs/cli.md#gmem-server).

### Fixed

- Parallel writers no longer fail with `SQLite error: database is locked`.
  Transactions are now opened with the write lock, so a writer waits for the
  busy timeout, now 30 seconds instead of 5; before, the first insert of a
  process could fail at once even when the other writer held the lock for
  milliseconds.

## [0.19.0-beta.1] - 2026-12-10

This is a prerelease: it is published as a GitHub prerelease and is not the
latest release. `gmem` is now CLI-only (the MCP server is removed), the
release binary is smaller (about 31 MiB with the `code` feature), and an
optional embedding server (`gmem server`) keeps the model loaded between
commands.

### Added

- `gmem server start|stop|restart|status|run`: an optional resident process
  that computes embeddings over a Unix domain socket (Linux and macOS), with a
  length-prefixed JSON protocol, a lazy model load, and an idle exit after 5
  minutes; see [docs/cli.md](docs/cli.md#gmem-server).
- Commands that embed use a running `gmem server` when its backend, model,
  revision and version match, and otherwise (or if the server fails) load the
  model in-process; mismatches and failures print one warning, and a
  long-lived process that began with a server looks for it again after 30
  seconds (one that began without a socket stays in-process).
  `remember` and `update` embed before opening their transaction.
  `GRAPHMEM_SERVER=off` bypasses the server. The server is never
  started automatically.
- `--format json` on every `gmem` command that prints results, including
  `gmem code`, so agents can parse the output; warnings stay on stderr.
- `gmem update`, `gmem relate`, and `gmem stats`; `gmem remember` takes
  repeatable `--entity kind:name` and `--json -` (a full payload with entities
  and relations on stdin); `gmem update --json -` reads back what
  `gmem show --format json` prints.
- `--type` on `gmem list` and `gmem search`, `--lexical` on `gmem search`,
  `--scope` on `gmem forget`, and `--root`, `--offset`, and `--limit` on the
  `gmem code` commands.
- Exit codes: 2 for an invalid request (including `flush` without `--yes`),
  3 for a memory or entity that was not found, 1 for any other failure.
- `GRAPHMEM_SOURCE=agent` logs recall events with source `agent`. Migration 3
  rebuilds `recall_events` and `recall_results` to allow it, keeping every
  row. The first open after upgrading rebuilds the recall log, which can take
  a while on a large log; other `gmem` processes wait for it.

### Changed

- Dev and test builds keep line tables only for the crate and no debug info
  for dependencies, which cuts incremental test builds from about 47 s to 6 s.
- The release workflow accepts SemVer prerelease tags such as `0.19.0-alpha.1`
  and publishes them as GitHub prereleases.
- Release builds now use fat LTO, one codegen unit, and stripped symbols, and
  `tokenizers` is unified on 0.22 (the version candle uses) with only the
  `onig` feature, which shrinks the binary and the dependency tree.
- `gmem scopes` now prints `name`, `current`, and `writable` columns, and
  always lists the current scope and `global`.
- `gmem list` and `gmem search` now reject a `--limit` outside 1 to 100, as
  `gmem graph` already did. `gmem remember` now also prints embedding
  truncation warnings on stderr.
- Model files are now downloaded by a small built-in client (`ureq` with
  rustls on `ring`, trusting the operating system's certificate store)
  instead of `hf-hub`, which drops about 175 crates (including `tokio`,
  `reqwest`, `hyper`, and `aws-lc-rs`) from the build. The cache layout is
  unchanged, so existing model caches keep working offline; download locks
  now live in `<cache_dir>/.locks/`, as in `hf-hub`.
- `HF_ENDPOINT` and the Hugging Face token are honored: `HF_TOKEN`, then the
  file at `HF_TOKEN_PATH`, then `$HF_HOME/token`, unless
  `HF_HUB_DISABLE_IMPLICIT_TOKEN` is set. The token is only sent to the
  endpoint host, never to a redirect target on another host.
- Downloads are checked against the advertised size, refuse redirects that
  downgrade https to http, and refuse responses whose length cannot be
  verified. `embedding.model` and `embedding.revision` are rejected when they
  contain `..`, absolute paths, or characters outside letters, digits,
  `-_.+` and `/`.

- The minimum supported Rust version is now 1.89 (`File::lock`, used for
  download locks).

- The Claude Code, Codex, OpenCode, and pi plugins now take their session
  guidance from one module (`plugin/guidance.js`), which the plugin skills
  match: recall with `gmem search --format json`, store with `gmem remember
  --entity` or `--json -`, revise with `gmem update`, and code lookups with
  `gmem code`, with `GRAPHMEM_SOURCE=agent` on recall. The Claude Code and
  Codex hooks inject guidance only when `gmem version` runs; otherwise session
  start prints a one-line `gmem not found` note and nothing is injected.

- The retrieval evaluation (`scripts/eval_retrieval.py`, `scripts/sweep_retrieval.sh`)
  and the code-tool agent benchmark (`eval/`) now drive the `gmem` CLI instead
  of the removed `gmem mcp`. The lexical retrieval numbers reproduce exactly;
  embedding-mode searches start a process per question, so they run slower.

### Fixed

- `gmem code diff` and `gmem code outline --depth` are now documented in
  `docs/cli.md`.
- pi and OpenCode guidance now names the resolved `gmem` executable by its
  absolute path when it is not on `PATH` (a downloaded binary or one chosen
  with `/graphmem-setup <path>`), instead of assuming `gmem`.
- Several `gmem` processes opening an old store at the same time no longer
  fail with `UNIQUE constraint failed: schema_migrations.version` or
  `database is locked`; they now take turns on a lock file
  (`memory.sqlite.migrate.lock`) next to the database.
- Several `gmem code` processes refreshing the same code index at once no
  longer repeat the indexing or fail with `database is locked`; writers take
  turns on a lock file (`code-v<N>.sqlite.lock`) next to the index and
  re-check what changed once they hold it. Commands that find the index
  current do not take the lock. A process waiting more than a second says so
  on stderr and gives up after ten minutes. Rebuilding a corrupt index also
  takes the lock, and an index the filesystem cannot switch to WAL is no
  longer rebuilt on every open. The migration lock waits the same way: it
  prints a notice after a second and gives up after ten minutes.
- A model pinned to a full commit hash in `revision` is now recognized as
  cached instead of logging "downloading model files" on every load.
- Recovering a corrupt code index no longer fails intermittently with
  `disk I/O error`. It now empties the database file in place instead of
  deleting it and its `-wal` and `-shm` files, which let a process still
  holding the old file delete the rebuilt index's WAL when it closed.
  Recovery waits about 30 seconds for other processes that hold the index
  open, then fails and asks to retry (the next run recovers). A process that
  already had the old index open gets a corruption error until it reconnects,
  so running the command again works.

### Removed

- The MCP server (`gmem mcp`) and its `rmcp`, `schemars`, and `tokio`
  dependencies. `gmem` is now CLI-only. Recall-log rows written by the MCP
  server still read as source `mcp`.
- MCP wiring from the Claude Code, Codex, OpenCode, and pi plugins, the
  `server.json` MCP Registry entry, and the `mcpName` package field. Plugin
  guidance and skills now describe the `gmem` CLI, and the
  `graphmem-mcp-for-dev` skill is renamed `graphmem-for-dev`.
- The `[runtime]` config table and `GRAPHMEM_TOKIO_WORKER_THREADS`; they only
  sized the MCP runtime. An existing `[runtime]` table is ignored.

## [0.18.0] - 2026-12-07

### Changed

- Updated `tree-sitter-agentica` to 0.11.0. Agentica outlines now parse safe
  navigation (`&.`) and pipe chains whose continuation lines start with `|>`,
  so the symbols after them keep their ranges, and the code index is rebuilt
  once.

## [0.17.0] - 2026-11-20

### Changed

- Updated `tree-sitter-agentica` to 0.9.0. Agentica outlines now recognize
  nested qualified type annotations, and the code index is rebuilt once.

## [0.16.0] - 2026-11-16

### Changed

- `tree-sitter-agentica` 0.8.0: current Agentica files (`private` lines
  instead of `export` declarations, raw `<<~EAG` heredocs) outline as
  complete, and a `module Name ... end` block is a `module` holding its
  members. The code index is rebuilt once. Files with the old `export`
  declarations (before Agentica 0.31) now report a partial outline, though
  their symbols are still listed.
- The signature of a one-line Agentica `def f(x: Int = 1) -> Int = x` stops
  before its body.

## [0.15.2] - 2026-11-08

### Changed

- `tree-sitter-agentica` 0.5.0: `extern module "lib"` blocks (Agentica
  0.26.0) are a `namespace` named by the library, with their functions and
  `resource` types nested under it, like `extern "lib"` blocks. The code index
  is rebuilt once.

## [0.15.1] - 2026-11-07

### Changed

- Agentica `extern "lib"` blocks are a `namespace` named by the library, with
  their functions, `callback` and `resource` types and C structs nested under
  it, and a re-export such as `export List.map` is listed as
  `reexport List.map`, so `find_symbol` finds it by `map` or `List.map`. The
  code index is rebuilt once.

## [0.15.0] - 2026-11-07

### Changed

- `tree-sitter-agentica` 0.4.0: `extern` blocks are indexed (C functions as
  `function`, `callback` and `resource` as `type`, C structs as `struct`).
  Files with type parameters, field defaults, regex literals, re-exports,
  hex, binary or octal integers, or exponents parse completely. The code index
  is rebuilt once.

## [0.14.0] - 2026-10-22

### Added

- Plugin skills `graphmem-memory-sync` (save a session's durable facts) and
  `graphmem-memory-compact` (merge memories into fewer dense ones), used only
  on request.
- MCP `list` tool: pages through memories newest first, unranked, with their
  entities and full content, in the same scopes `recall` reads; it does not
  change access counts. `gmem list` gains `--offset`.
- `gmem tokens` counts tokens with the active embedding model's tokenizer from
  the local model cache, for text, one memory (`--id`) or every memory over
  the model's limit (`--over-limit`).
- `inspect` and `gmem show` also return the memory's entities and the
  relations between them.

## [0.13.0] - 2026-10-20

### Added

- Agentica (`.agc`) is indexed by the code tools through `tree-sitter-agentica`
  0.3.0: functions, structs and their fields, enums and their variants, module
  constants, `type` aliases, and imports, which `code_imports` lists by path.
  Files with case guards, nested patterns, default parameter values, heredocs
  or digit separators parse completely.
- With `kind: "import"` (`--kind import`), `find_symbol` and `gmem code find`
  rank an import whose path ends in `/query` with the `.query` suffix
  matches, in every language: `queue` finds `std/queue` and `http` finds Go's
  `net/http`.

### Fixed

- C and C++ functions that return a pointer or a reference (`int *f()`,
  `Box &self()`), including C++ methods, are outlined and found by name
  instead of being left out. C globals and struct, union and class fields are
  named without their declarators (`global_ptr`, not `*global_ptr`; `buf`, not
  `buf[16]`; `x`, not `x = 5`), members inside `#if` blocks of a struct or
  class body are listed, and a C prototype that returns a pointer is no
  longer listed as a variable (#41).

## [0.12.0] - 2026-10-16

### Added

- `gmem health` reports never-accessed and idle memories per type, the recall
  log, and memories whose `**Where**` paths are missing from their checkout.
- Searches and inspections are recorded in a local recall log (schema version
  2) with their source (`cli` or `mcp`), query, scopes, and the ranked results.
  Searches that return nothing are recorded too.

## [0.11.0] - 2026-10-09

### Added

- MCP `list_scopes` discovers stored scopes, the current scope, and write
  permissions without changing the read selection or write context.
- Repeatable CLI `list` and `show` scope selections support explicit
  cross-project reads; explicit reads include global without adding the current
  repository.

### Changed

- CLI and TUI memory reads default to the current Git repository plus global,
  matching MCP; outside Git, the default remains global.
- Memory creation, updates, and deletion allow only current-repository and
  global scopes. Memories shared with foreign projects are read-only.
- Flush validates scope permissions transactionally and refuses the entire
  operation if any memory belongs to a foreign scope.

### Fixed

- Scoped memory listing applies its limit in SQLite instead of loading the
  entire selected history before truncating the results.

## [0.10.1] - 2026-10-08

### Added

- `graphmem` npm command that downloads and verifies the native binary on its
  first run, so `npx -y @sonic182/graphmem mcp` works without a prior install.
  The `gmem` command still never downloads on its own.
- `mcpName` in `package.json` and `server.json` for the official MCP Registry.

## [0.10.0] - 2026-10-05

### Changed

- npm installation no longer runs `postinstall` or downloads a binary. Run the
  explicit installer, or approve Pi's first-session download prompt.
- Pi and OpenCode resolve native or package-local binaries by absolute path,
  preserve user MCP configuration, and inject guidance only after connection.
  Pi provides `/graphmem-setup`; OpenCode reports an explicit installer command.

### Fixed

- Export the npm package root for OpenCode plugin loading, alongside `/server`.
- Quote Windows installer recovery paths with double quotes so commands also
  work in Command Prompt, including paths with spaces or apostrophes.

## [0.9.3] - 2026-10-05

### Fixed

- Declare the Pi host package as an optional peer dependency in the npm release,
  keeping standalone npm installs from pulling in Pi. Version 0.9.2 had already
  been published to npm before this metadata fix and cannot be republished.

## [0.9.2] - 2026-10-04

### Changed

- The npm package now includes the Markdown documentation while excluding the
  large banner asset; README and Pi gallery images use the stable GitHub URL.
- The Pi package listing has a descriptive summary, gallery image, and keywords
  highlighting coding-agent memory, semantic search, and the knowledge graph.
- The README highlights the Pi npm install command, and Pi setup instructions use
  its built-in MCP configuration instead of the obsolete adapter workflow.

## [0.9.1] - 2026-10-04

### Added

- npm installation via `npm install --global @sonic182/graphmem`, with a `gmem` launcher
  that reuses an existing working binary or downloads and verifies the matching
  GitHub Release binary. `gmem-install` retries binary installation when npm
  lifecycle scripts are disabled.
- npm package tests and a package file allowlist; installation instructions now
  cover npm alongside manual binary and Cargo installation.

## [0.9.0] - 2026-10-02

### Added

- Racket (`.rkt`, `.rktl`) is indexed by the code tools: modules, structs,
  functions, macros, constants, and `require` imports.
- A real-repository [code navigation validation baseline](docs/roadmap/code-navigation-validation.md)
  for Phoenix/Elixir and Python, covering indexing and query timings,
  definition accuracy, output size, and the known Memoize extraction gap.

### Fixed

- Code indexes use versioned filenames (`code-v{N}.sqlite`), so binaries with
  different schema/extractor versions no longer wipe each other's cache.
  Older caches are left untouched.
- Racket phase-shifted `require` forms (`for-syntax`, `for-template`,
  `for-label`, and `for-meta`) extract every nested module spec.
  `for-meta` skips its phase argument, including `#f`. Imports retain their
  individual source ranges and remain siblings, avoiding missing imports in
  depth-limited outlines and false parent names in symbol lookups.

## [0.8.0] - 2026-10-01

### Added

- `gmem code imports <FILE>` and the MCP `code_imports` tool list declared
  imports with their source ranges without resolving them to files. Ruby
  `require_relative`/`load`, PHP `require`/`include`, Bash `source`, Rust
  `extern crate`, and JavaScript/TypeScript `require()`, `import()`,
  `export ... from`, and `import x = require()` are listed too.
- `gmem code outline <FILE> --depth N` and the MCP `code_outline` `depth`
  argument limit how deeply nested symbols are listed; 0 returns top-level
  symbols only. Pagination counts only the symbols within that depth.
- `gmem code diff <BASE> [HEAD]` and the MCP `code_diff` tool list the symbols
  added, removed, or modified between the merge base of two Git revisions and
  the head, per changed file, by outlining both versions in memory. Edits
  inside a nested symbol are reported on that symbol only; renamed symbols
  appear as removed plus added; unsupported and binary files are listed as
  skipped. The MCP tool answers in compact plain text rather than JSON (about
  7× smaller than `git diff` on real repositories) and reports at most `limit`
  changed files (default 200).

### Changed

- `export ... from` is now outlined as an `import` instead of a `module`, so
  `find_symbol` with `kind: "module"` no longer returns re-exports. The new
  import forms (for example Bash `source`) also appear as `import` symbols in
  `code_outline` and `find_symbol`. The code index is rebuilt once on upgrade to
  pick up the new symbols.
- The MCP `code_outline`, `code_imports`, and `find_symbol` tools answer in
  plain text, like `code_diff` and the CLI, instead of JSON. Nesting is
  shown by indentation, and signatures only when they add to the name.
  Columns, outline indexes, and `fresh` markers are gone. An outline of a
  200-symbol file shrinks from 69 KB to 9 KB on the wire.
- `gmem code find` prints `path:start-end<TAB>kind name`, then the parent,
  freshness, and signature only when they apply. Its `N of TOTAL matches`
  and `truncated` notes now go to stdout. `gmem code outline` adds
  signatures.
- The session-start context tells the agent to load the
  `graphmem-code-analysis` skill before its first code lookup, and the skill
  now also triggers on addressing PR review comments and reading another
  checkout.

### Fixed

- The MCP `find_symbol` and `code_outline` tools refresh the code index on the
  blocking thread pool instead of a Tokio worker. A long first index, or calls
  queued behind it, no longer stalls the memory tools.

## [0.7.1] - 2026-09-30

### Fixed

- Windows MSVC builds with the `code` feature use the upstream SCSS grammar
  build fix, which selects a compiler-compatible warning flag. Other platforms
  retain the crates.io dependency. CI now checks this feature on Windows before
  release builds.

## [0.7.0] - 2026-09-30

### Added

- The code index outlines CSS and SCSS: rule sets (named by their selector
  list), `@media`, `@supports`, `@keyframes`, SCSS `@mixin` and `@function`,
  `--custom` properties and `$variables`, and `@import`, `@use`, and `@forward`
  as imports. `.min.css` files are skipped like `.min.js`.
- HTML `<style>` and HEEx (including `~H`) `<script>` and `<style>` bodies are
  outlined at their position in the file.
- `graphmem-code-analysis` skill in the Claude Code, Codex, OpenCode, and pi
  plugins. It covers which of `find_symbol` and `code_outline` fits a task,
  how to read `coverage`, `truncated`, and `freshness`, and when to fall back
  to `rg` or `ast-grep` for call sites and references. The session guidance
  points agents to it.

## [0.6.0] - 2026-09-30

### Added

- `gmem reembed` now reports model loading and per-type processing progress on
  stderr during long migrations.
- Optional `code` Cargo feature (on in release builds): `gmem code
  index|outline|find` and the `code_outline` and `find_symbol` MCP tools
  outline Rust, Go, Zig, C, C++, Python, JavaScript/JSX,
  TypeScript/TSX, Elixir (with `~H`), HEEx, EEx, Ruby, PHP, SQL, Bash, and
  HTML `<script>` from a separate, rebuildable index per Git checkout.
  `[code] enabled = false` or `GRAPHMEM_CODE=off` hides them, and
  `[code] max_files` (or `GRAPHMEM_CODE_MAX_FILES`, default 20,000) bounds the
  files indexed per checkout. Indexing parses files in parallel, on
  `[code] index_threads` threads (`"auto"` or a number; also
  `GRAPHMEM_CODE_INDEX_THREADS`).
  `find_symbol` refreshes the index before searching, and reports `total` and
  `truncated`. It also matches last name segments (`ConsentLive`,
  `public.users`), and leaves out imports and template usages unless `kind`
  asks for them. `gmem mcp` keeps serving the memory tools when the code index
  or its configuration is broken, and a corrupt `code.sqlite` is recreated.
- Plugin session and subagent guidance points agents to `find_symbol` and
  `code_outline` when those tools are available.

## [0.5.0] - 2026-09-29

### Added

- `gmem version` prints the installed binary version.
- Keyboard-driven `gmem tui` to browse memories and graph nodes, filter
  memories, view colored Markdown details, edit memory text with an external
  editor, and delete with confirmation.
- ModernBERT embedding checkpoints with CLS pooling, including the
  multilingual `ibm-granite/granite-embedding-97m-multilingual-r2`. Set it as
  `[embedding] model` and run `gmem reembed` to migrate existing vectors.

### Changed

- Embedding inputs are capped at 2,048 tokens (or the checkpoint's lower
  `max_position_embeddings`) to bound long-context attention memory. Truncation
  continues to be reported in warnings.
- ModernBERT uses F32 inference, including on CUDA, to support GPUs without
  BF16 kernels.
- Retrieval evaluations now reuse cached vectors across graph runs and sweep
  configurations over one ingested store, avoiding repeated embedding and
  ingestion work.

### Fixed

- MCP repository scopes now use Git's common directory so linked worktrees share
  memories, including when the repository is bare. Explicit checkout paths
  resolve to the shared scope; separate clones remain isolated.
- ModernBERT now rejects checkpoints with unsupported bias flags or pooling,
  and invalid attention dimensions return errors instead of panicking. Layer
  normalization load errors are no longer silently ignored.
- Graph paths now include self-relations in both directions without following
  them repeatedly.

## [0.4.0] - 2026-09-28

### Added

- CPU-only prebuilt `gmem` binaries for Linux x86-64, macOS Intel and Apple
  Silicon, and Windows x86-64. Version tags publish archives and SHA-256
  checksums to GitHub Releases; manual workflow runs build artifacts without
  publishing a release.

## [0.3.2] - 2026-09-28

### Fixed

- `recall`/`search` and `inspect`/`show` now update `last_accessed_at` and
  increment `access_count` for each memory returned. List commands and internal
  reads do not count as accesses.

## [0.3.1] - 2026-09-22

### Fixed

- MCP responses now always include `warnings` as an array, including `[]` when
  no embedding input was truncated. This keeps emitted `remember`, `recall`,
  and `relate` responses consistent with their required output schemas.

## [0.3.0] - 2026-09-22

### Added

- `warnings` field on the `remember`, `recall`, and `relate` responses, set
  when an input was longer than the embedding model's token limit and was
  truncated before embedding. Truncation was silent before, so an agent could
  store a long memory and never learn that only its first tokens affect
  ranking. The field is omitted when nothing was truncated, and each truncated
  document is also logged as a warning.
- `gmem://embedding` MCP resource, returning the active model, revision, and
  the exact `max_tokens` read from the checkpoint's `config.json`. Only that
  file is fetched, from the local cache once the model has been used, and
  `max_tokens` is null when embeddings are disabled.
- The `initialize` instructions now name the active embedding model, or report
  that embeddings are disabled and recall is lexical.

## [0.2.0] - 2026-09-22

### Added

- `update` MCP tool, which revises one memory in place by `id`. The `content`,
  `memory_type`, and `importance` fields you pass replace the stored ones and
  the fields you omit are kept, so a decision that changed no longer has to be
  stored as a second, competing memory. Scopes, entities, and relations are
  left untouched.
- Re-embedding of updated content in the same transaction as the update, so a
  model that cannot load or embed leaves the memory unchanged, matching how
  `remember` stores nothing on an embedding failure.
- `memory_type` filter on `recall`, applied before ranking and matched without
  regard to case. A filtered-out memory neither seeds nor propagates graph
  rank, and the filter works on both the semantic and the lexical path.
- Scope enforcement on the id-addressed tools. `inspect`, `update`, and
  `forget` now reach only a memory that has no scopes, a `global` memory, or
  one in the server's own repository scope, and report `memory not found`
  otherwise. Ids are allocated across the whole store, so before this an agent
  in one repository could read, overwrite, or delete another repository's
  memory by guessing an id, despite recall's scope isolation. The three tools
  take the same optional `scopes` argument as `remember` and `recall`, so a
  repository other than the server's startup one stays reachable by naming it
  explicitly. The `gmem` CLI stays unrestricted.
- The **What** / **Why** / **Where** / **Learned** shape for durable saves,
  documented in the `graphmem-mcp-for-dev` skill and in the session guidance
  the Claude Code, OpenCode, and pi plugins inject.

### Changed

- Session and subagent guidance now tells agents to revise a superseded memory
  with `update` instead of storing a duplicate, and names the `memory_type`
  vocabulary (`decision`, `convention`, `constraint`, `incident`,
  `observation`) that the new recall filter matches on.
- An update that changes only `memory_type` or `importance` no longer loads the
  embedding model and no longer discards the stored vector. Neither field is
  part of the embedded document, so such a change used to fail when the model
  was unavailable, and drop a still-valid vector when embeddings were disabled.
- `Database::update_memory` is now a wrapper over `update_memory_with_vector`,
  mirroring how `remember_with_graph` wraps `remember_with_graph_and_vectors`.

## [0.1.1] - 2026-09-16

Versions up to 0.1.1 predate this changelog; see the commit history for their
contents.

[unreleased]: https://github.com/sonic182/graphmem/compare/0.20.0...HEAD
[0.20.0]: https://github.com/sonic182/graphmem/compare/0.19.0...0.20.0
[0.19.0]: https://github.com/sonic182/graphmem/compare/0.19.0-beta.3...0.19.0
[0.19.0-beta.3]: https://github.com/sonic182/graphmem/compare/0.19.0-beta.2...0.19.0-beta.3
[0.19.0-beta.2]: https://github.com/sonic182/graphmem/compare/0.19.0-beta.1...0.19.0-beta.2
[0.19.0-beta.1]: https://github.com/sonic182/graphmem/compare/0.18.0...0.19.0-beta.1
[0.18.0]: https://github.com/sonic182/graphmem/compare/0.17.0...0.18.0
[0.17.0]: https://github.com/sonic182/graphmem/compare/0.16.0...0.17.0
[0.16.0]: https://github.com/sonic182/graphmem/compare/0.15.2...0.16.0
[0.15.2]: https://github.com/sonic182/graphmem/compare/0.15.1...0.15.2
[0.15.1]: https://github.com/sonic182/graphmem/compare/0.15.0...0.15.1
[0.15.0]: https://github.com/sonic182/graphmem/compare/0.14.0...0.15.0
[0.14.0]: https://github.com/sonic182/graphmem/compare/0.13.0...0.14.0
[0.13.0]: https://github.com/sonic182/graphmem/compare/0.12.0...0.13.0
[0.12.0]: https://github.com/sonic182/graphmem/compare/0.11.0...0.12.0
[0.11.0]: https://github.com/sonic182/graphmem/compare/0.10.1...0.11.0
[0.10.1]: https://github.com/sonic182/graphmem/compare/0.10.0...0.10.1
[0.10.0]: https://github.com/sonic182/graphmem/compare/0.9.3...0.10.0
[0.9.3]: https://github.com/sonic182/graphmem/compare/0.9.2...0.9.3
[0.9.2]: https://github.com/sonic182/graphmem/compare/0.9.1...0.9.2
[0.9.1]: https://github.com/sonic182/graphmem/compare/0.9.0...0.9.1
[0.9.0]: https://github.com/sonic182/graphmem/compare/0.8.0...0.9.0
[0.8.0]: https://github.com/sonic182/graphmem/compare/0.7.1...0.8.0
[0.7.1]: https://github.com/sonic182/graphmem/compare/0.7.0...0.7.1
[0.7.0]: https://github.com/sonic182/graphmem/compare/0.6.0...0.7.0
[0.6.0]: https://github.com/sonic182/graphmem/compare/0.5.0...0.6.0
[0.5.0]: https://github.com/sonic182/graphmem/compare/0.4.0...0.5.0
[0.4.0]: https://github.com/sonic182/graphmem/compare/0.3.2...0.4.0
[0.3.2]: https://github.com/sonic182/graphmem/compare/0.3.1...0.3.2
[0.3.1]: https://github.com/sonic182/graphmem/compare/0.3.0...0.3.1
[0.3.0]: https://github.com/sonic182/graphmem/compare/0.2.0...0.3.0
[0.2.0]: https://github.com/sonic182/graphmem/compare/0.1.1...0.2.0
[0.1.1]: https://github.com/sonic182/graphmem/releases/tag/0.1.1
