---
name: graphmem-code-analysis
description: Locates definitions, declared imports, file structure, and the symbols changed between Git revisions with the Graphmem (gmem) `gmem code find`, `outline`, `imports`, and `diff` commands, instead of grepping or reading whole files. Use when finding where a function, class, module, component, SQL object, or CSS selector is defined, listing imports declared by a file, outlining a file before reading or editing it, following a stack trace to its source, reviewing a branch, PR, or commit, addressing PR review comments, refactoring, or renaming code, reading code in another Git checkout (`--root <dir>`), and when a plan needs exact path:line citations. Covers when to fall back to rg or ast-grep for call sites and references, which these tools do not index.
compatibility: Requires the gmem binary on PATH with code tools enabled (built with the code feature, and not turned off by `[code] enabled = false` or GRAPHMEM_CODE=off)
---

# Code analysis with Graphmem

`gmem code find` and `gmem code outline` read a syntax index of the Git checkout (the
current directory). Both refresh it themselves before answering, re-reading only files whose size or
modification time changed, so there is no index step to run first.
`gmem code imports` lists the imports declared in one file. `gmem code diff` outlines
both versions of each file changed between two revisions, without the index,
and lists the symbols added, removed, or modified. These tools expose
definitions and declared imports only: they do not resolve imports to files or
show call sites, references, types, or arbitrary text.

## Default workflow

1. You have a name → `gmem code find <name>`. You have a file → `gmem code outline <file>`.
2. Read only the returned `start-end` line range, not the whole file.
3. For who calls or references it, use `rg -w <name>` or `ast-grep`. The gmem
   tools do not see usages, so never conclude "unused" from them.
4. When `gmem code` is unavailable, or the file's language is not supported (see
   `gmem code --help`), use `rg`/`ast-grep` from the start.

## By task

| Task | First step | Then |
| --- | --- | --- |
| Where is X defined? | `gmem code find X` | read that range |
| Which imports does a file declare? | `gmem code imports <FILE>` | inspect the import names and source ranges; this does not resolve them to files |
| Understand or edit a large file | `gmem code outline <file> --depth 0` or `1` | raise `depth` only where needed, then read only the symbols involved |
| Stack trace or error names a function | `gmem code find <name> --kind function` (or `method`) | read the frame's range |
| Review a branch, PR, or commit | `gmem code diff <base> [head]` | read only the changed symbols' ranges; `rg`/`ast-grep` for callers of what changed |
| Rename, or impact of a signature change | `gmem code find` for the definition | `rg -w`/`ast-grep` for every reference |
| Plan that cites locations | `gmem code outline` the files involved | cite `path:start` from the result |
| Code in another checkout | add `--root <dir>` (the checkout or any directory inside it), or run from inside it | same as above |

## Querying `gmem code find`

Matching ignores case and ranks in this order:

1. Exact name. An Elixir name also matches `name/arity`: `render` finds
   `render/2`. Querying `render/2` ranks that arity first but can also return
   prefix matches such as `render/20`; verify the returned name for an exact arity.
2. Name ending in `.query`: `ConsentLive` finds `MyAppWeb.ConsentLive`,
   `users` finds `public.users`, and `btn-primary` finds the CSS rule named
   `.btn, .btn-primary`. An import ending in `/query` ranks here too: with
   `--kind import`, `queue` finds `std/queue` and `http` finds `net/http`.
3. Prefix: `fetch_` finds `fetch_user`.

Narrow a common name with `--kind`. Raise `--limit` (up to 100) when the result
ends with an `<n> of <total> matches` line. Read
[references/symbol-kinds.md](references/symbol-kinds.md) when you need a
`--kind` value for a language, or when a language's names or kinds do not look
the way you expected.

## Output and paging

Output is plain text by default. Add `--format json` (a global flag) when you
parse it: `find` prints `{"hits": [{"path", "language", "freshness", "parent",
"symbol"}], "total", "truncated"}`; `outline` and `imports` print `{"path",
"language", "coverage", "symbols": [{"depth", "name", "kind", "start", "end",
"signature", ...}], "total", "next_offset"}`; `diff` prints `{"base", "head",
"files": [{"path", "status", "coverage", "symbols": [{"change", "symbol"}]}],
"skipped", "total"}`. Page a long `outline` or `imports` with `--limit <n>` and
`--offset <n>`; text mode ends with `next_offset <n> of <total>` while more
remain. `find` and `diff` take `--limit`. Failures (an unknown revision, a
missing file) exit with 1 and a message on stderr.

## Gotchas

- Text results are one line per match or symbol:
  `path:start-end<TAB>kind name[<TAB>in parent][<TAB>stale|missing][<TAB>signature]`
  from `gmem code find`, and `start-end<TAB>kind name[<TAB>signature]` under a
  `path<TAB>language<TAB>coverage` line from `gmem code outline`, indented two
  spaces per nesting level. The signature is the first source line, shown only
  when it adds parameters, types, or values to the name; a multi-line header
  is cut after its first line.
- Several matches are an ambiguity to resolve with the path and `in <parent>`,
  not a ranking: the first match is not the resolved target, and the tool
  never picks one.
- An empty result does not prove a name is absent. It may be past
  `[code] max_files` (a `truncated:` line), in a file Git ignores, generated,
  minified (`.min.js`, `.min.css`), or in an unsupported language. Confirm with
  `rg` before saying it does not exist.
- Imports, HEEx `component`/`slot` usages, and EEx `expression`s are left out
  unless `--kind` asks for them (`import`, `component`, `slot`,
  `expression`). Use `gmem code find --kind import` to locate matching
  import declarations across the checkout, or `gmem code imports` to list every
  import declared by one file. Imports are syntax only: neither command resolves
  an imported name to a file or dependency. Only import forms the parser
  recognises are listed, even when `coverage` is `complete`; loading through
  other APIs is not: `rg` for those when absence matters.
- Coverage `partial: <reason>` means symbols may be missing from the outline.
  EEx is always partial (directives only), and the SCSS grammar rejects
  `@extend %placeholder`. Fall back to reading or `rg` for the gap.
- A `stale` or `missing` column on a match means the file changed between the
  refresh and the read. Call again rather than trusting the line numbers.
- Use `--depth` to keep the outline of a large file small. In JSON, use a symbol's `depth` rather than `parent` once `--depth`, `--offset` or `--limit` is set.
- `gmem code diff` compares the merge base of `base` and `head`, as a PR does, and
  answers in plain text: one `path<TAB>status` line per file, then
  `  <+|-|~> start-end<TAB>kind name[<TAB>signature]` per symbol. It is
  structural: a renamed symbol shows as removed plus added, and an edit inside
  a nested symbol is reported on that symbol only, not on its parents. HEEx
  usages inside a function are folded into that function. Lines refer to
  `head`, or to the merge base for removed symbols. Files on `skipped` lines,
  or with a `partial` third column, need `git diff` instead.
- `.h` headers are parsed as C++. HTML and HEEx `<script>`/`<style>` bodies are
  outlined at their real lines in the file, including inside Elixir `~H`.
- The first call in a large checkout that was never indexed can be slow. To
  build the index ahead of time, or to see which files were skipped, run
  `gmem code index` in the checkout. Code commands need no embedding model, so
  `gmem server` does not affect them.

## Relation to memory

Do not store symbol locations or outlines with `remember`: they are derivable
from the code and go stale. Decisions, conventions, and failure causes about
the code are durable; store those following the `graphmem-for-dev` skill.
