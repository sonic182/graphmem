---
name: gmem-development
description: Guides development in the Graphmem/gmem Rust repository — its layered hexagonal architecture, the check/test/lint/fmt feedback loop, and testing conventions. Use when writing, reviewing, or debugging gmem code, or when a CLI command needs a manual smoke test.
compatibility: Rust repository with a built `gmem` binary (`cargo build`).
---

# Developing Graphmem (gmem)

Graphmem is a local memory service (scoped narrative memories + an unscoped
entity graph) exposed as a CLI (`gmem ...`). Storage is SQLite; semantic recall uses local Candle embeddings
plus Personalized PageRank over the entity graph, with SQLite FTS5 as a
lexical fallback/comparison mode. Background: `CLAUDE.md`, `README.md`,
`Project_doc.md`, `docs/cli.md`.

## Architecture

A small layered/hexagonal split — know which file a change belongs in before
writing it:

- `src/domain.rs` — domain data and invariants (PageRank, matching, etc.).
  Must not depend on Clap, rusqlite, or transport code. Unit-test this layer.
- `src/infrastructure/` — external adapters: `sqlite.rs` (schema + storage),
  `embedding.rs` (Candle model loading/inference), `config.rs`,
  `logging.rs`, `repository.rs`.
- `src/application.rs` — use cases that coordinate domain + infrastructure
  (e.g. `semantic_results`, `memory_vector`). Generic over the
  `EmbeddingModel` trait rather than a concrete embedder.
- `src/cli.rs` — human CLI: argument parsing, output formatting, delegates
  to `application.rs`.
- `src/main.rs` — composition root (concrete adapters, process exit codes).

**Load-bearing convention:** don't add ports, repository traits, factories,
events, or DI machinery until a second adapter or a real testing boundary
requires one. When it *does* show up, the minimal fix is usually a plain enum
matched once at the construction boundary — e.g. `Embedder`'s `Backbone` enum
(`Qwen3` / `DistilBert`) in `src/infrastructure/embedding.rs`, added only once
a second model architecture was actually needed, not before.

## Feedback loop

- `rg` for text search, `ast-grep` for syntax-aware search — both preferred
  over plain `grep`/manual reading when available.
- `just check` / `just test` / `just lint` while iterating (package-scoped).
- `just fmt` after edits.
- `just verify` (fmt-check + check + lint + test) before handing off changes.
- `just ra` for supplemental rust-analyzer diagnostics.
- Command output goes to stdout; application logs belong on stderr /
  `$GRAPHMEM_HOME/logs/graphmem.log`.

## Testing conventions

Prefer integration tests for SQLite and CLI behavior; add unit tests only
for pure domain logic. Existing examples to follow:

- `tests/storage.rs`, `tests/search.rs` — SQLite behavior end-to-end.
- `tests/cli.rs` — spawns the built binary as a subprocess.
- `src/domain.rs` / `src/infrastructure/embedding.rs` unit tests — small,
  pure-function tests (PageRank math, weight-name mapping) that don't need a
  process or a database.

Real embedding-model tests are avoided in the automated suite (network +
multi-hundred-MB download); tests that touch `Embedder` disable embeddings
via `config.toml` (`[embedding]\nenabled = false`) or fake the
`EmbeddingModel` trait. Do the same in new tests unless you're specifically
testing embedding behavior — then smoke-test it manually with a scratch
`GRAPHMEM_HOME` (`GRAPHMEM_HOME=$(mktemp -d) target/debug/gmem search ...`)
rather than adding it to `just test`.
