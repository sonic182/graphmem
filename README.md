# Graphmem

[![CI](https://github.com/sonic182/graphmem/actions/workflows/ci.yml/badge.svg)](https://github.com/sonic182/graphmem/actions/workflows/ci.yml)

![Graphmem — Shared, local memory for coding agents](https://raw.githubusercontent.com/sonic182/graphmem/master/docs/assets/graphmem-banner.png)

Shared, local memory for coding agents. Keep project decisions across sessions
and tools with SQLite storage, local semantic search, and linked entities.
Claude Code, Codex, OpenCode, and pi agents can share the same store through the `gmem` CLI.

Optional code tools find definitions, outline files, list imports, and compare
symbols between Git revisions.

## Install

```sh
npm install --global @sonic182/graphmem
gmem-install
gmem version
```

The npm package contains launchers. `gmem-install` explicitly downloads and
verifies the matching CPU binary, or reuses a working native `gmem` on your
`PATH`. Package installation itself downloads no binary. After upgrading the
package, run `gmem-install` again; separately installed binaries are not replaced.

The `graphmem` command downloads and verifies the binary on its first run; `gmem`
never downloads anything on its own.

Alternatively, download your platform's archive from
[GitHub Releases](https://github.com/sonic182/graphmem/releases/latest), verify
it against `SHA256SUMS`, and put the extracted executable on your `PATH`.
Linux releases require glibc 2.39 and OpenSSL 3. For other systems or CUDA,
[build from source](docs/setup.md#build).

## Use it with your coding agent

Plugins include skills and guidance to recall context before
work and save durable decisions afterward.

| Agent | Install |
| --- | --- |
| Claude Code | `claude plugin marketplace add sonic182/graphmem`, then `claude plugin install graphmem@graphmem` |
| Codex | `codex plugin marketplace add sonic182/graphmem`, then `codex plugin add graphmem@graphmem` |
| OpenCode | `opencode plugin @sonic182/graphmem --global` |
| pi | `pi install npm:@sonic182/graphmem` |

Claude Code and Codex need `gmem` and Node.js on `PATH`. In Codex, trust the
Graphmem hooks in `/hooks` and start a new thread. Pi offers binary setup on first
startup; OpenCode prints an installer command if needed.

See [plugin setup and troubleshooting](docs/plugins.md).

## CLI

```sh
gmem remember "Use nextest for integration tests" \
  --type convention --scope repo:/absolute/path/to/project
gmem search "integration tests" --format json
gmem update 12 --importance 0.8
gmem relate service:billing depends_on database:sessions
gmem stats
gmem tokens --over-limit   # memories the embedding model truncates
gmem tui
```

Memories default to the current Git repository; `git` must be on `PATH`.
Outside a repository, the default scope is `global`. Reads always include global
memories; explicitly select other projects with `--scope`.
Writes are limited to the current repository and `global`, including updates and
deletions. `gmem scopes` lists the scopes in the store;
`gmem list` pages through the memories of a selection.
`--format json` prints machine-readable output for every command that prints results, and failures
use distinct exit codes (2 invalid request, 3 not found); see the CLI reference.
Data lives in `~/.graphmem`; set `GRAPHMEM_HOME` to use another directory.

[CLI reference](docs/cli.md)

## Keeping the model loaded

Every `gmem` call that needs embeddings loads the model, which dominates the time of a search (about 256 ms with the default MiniLM model, about 40 ms with a resident model) and grows with larger models. An optional local server keeps the model in memory:

```sh
gmem server start     # start it detached (no-op if already running)
gmem server status    # model, uptime, idle time; exit 3 if not running
gmem server restart   # pick up a changed model or config.toml
gmem server stop
gmem server run       # foreground, for systemd, launchd or debugging
```

It is never required. When a compatible server is running, `search`, `remember`, `update`, `relate` and `reembed` use it automatically; otherwise they load the model themselves, so nothing breaks if it is missing, stale or stopped. It exits on its own after 5 minutes without requests and keeps its state files in the data directory. It helps most with larger models and many agent calls in a row. Set `GRAPHMEM_SERVER=off` to ignore it, for example when debugging. See the [server reference](docs/cli.md#gmem-server).

## Code navigation (optional)

Release binaries include these commands; source builds need `--features code`.

| Command | Purpose |
| --- | --- |
| `gmem code find` | Find a definition and its source range |
| `gmem code outline` | List a file's definitions and nesting |
| `gmem code imports` | List declared imports |
| `gmem code diff` | Compare symbols between Git revisions |

```sh
gmem code find CodeService
gmem code outline src/application/code.rs
gmem code imports src/application/code.rs
gmem code diff origin/master
```

These commands work on Git checkouts without an embedding model. They index
definitions, not call sites or references; use `ast-grep` for those.
Set `GRAPHMEM_CODE=off` to disable the code commands.

[Options and supported languages](docs/cli.md#gmem-code) ·
[Benchmark results and limitations](docs/evaluation/code-tools-agent-benchmark.md)

## Configuration

No config file is required. To customize embeddings, retrieval, or code indexing,
create `~/.graphmem/config.toml`. See the [configuration reference](docs/setup.md#configuration).

## Build

See [source builds and CUDA setup](docs/setup.md#build).

## Development

```sh
just verify
```

Runs formatting checks, compilation, Clippy, and tests.
[Design](docs/design.md) · [Schema evolution](docs/schema-evolution.md)

To preview the documentation site, run `hugo server --source site`.
See [site setup](site/README.md).

## License

[MIT](LICENSE).
