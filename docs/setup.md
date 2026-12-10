# Build and configuration

## Build

Stable Rust is required. CPU builds need no extra feature:

```sh
cargo build
```

With CUDA support (and a working CUDA toolkit):

```sh
cargo build --features cuda
cargo build --release --features cuda
```

With the code navigation tools (`gmem code`; release binaries include them).
They outline Rust, Go, Zig, C, C++, Python, JavaScript/TypeScript,
Elixir/Phoenix templates, Ruby, PHP, Racket, Agentica, SQL, Bash, CSS, SCSS, and HTML
`<script>`/`<style>`, and add
about 20 MB to the binary:

```sh
cargo build --features code
```

On GPUs older than Ampere (compute capability below 8.0, such as GTX 16xx and RTX 20xx), recent toolkits (CUDA 12.9 and 13.x) fail to build: `candle-kernels` 0.11 redefines `__hmax_nan`/`__hmin_nan`, which those headers now provide (`nvcc` fails in `src/compatibility.cuh`). This is tracked upstream in [huggingface/candle#3737](https://github.com/huggingface/candle/issues/3737). Make sure `nvcc` is on `PATH` (on Arch/Manjaro, `/opt/cuda/bin`).

For full performance on the machine that will run it, build for the local CPU so the compiler can use its newest instructions (AVX2, AVX-512, and so on). This speeds up CPU embedding inference in particular. Drop `cuda` from the feature list if you have no CUDA toolkit:

```sh
RUSTFLAGS="-C target-cpu=native" cargo build --release --features cuda,code
```

A `target-cpu=native` binary may crash with an illegal instruction on older or different CPUs. Build it on the machine that runs it, and do not ship it. Release artifacts target a generic CPU.

The binary is `target/debug/gmem` or `target/release/gmem`.

## Configuration

Configuration is optional — the values below are the built-in defaults and Graphmem runs fine without a config file. To change any of them, create `~/.graphmem/config.toml` (or `$GRAPHMEM_HOME/config.toml`):

```toml
[embedding]
enabled = true
backend = "auto"       # auto, cpu, or cuda
model = "sentence-transformers/msmarco-MiniLM-L6-cos-v5"
revision = "main"
cache_dir = "/home/user/.graphmem/models"
# batch_size = 16      # texts per model call; default 1 on CPU, 16 on CUDA

[retrieval]
seed_top_k = 20            # memories kept as PageRank seeds
seed_temperature = 0.05    # lower sharpens the gap between seeds
memory_seed_weight = 0.5   # share of seed mass for memories vs. the graph
entity_anchor_weight = 0.2 # pull toward entities named in the query
damping = 0.5

[code]
enabled = true         # only in builds with --features code
max_files = 20000      # source files indexed per checkout
index_threads = "auto" # or a number of parsing threads
```

`[code] enabled = false` (or `GRAPHMEM_CODE=off`) hides `gmem code` in a binary built with them. Raise `max_files` (or set `GRAPHMEM_CODE_MAX_FILES`) for a larger checkout; the first index then takes longer. `index_threads` (or `GRAPHMEM_CODE_INDEX_THREADS`) sets how many threads parse files while indexing. `"auto"` uses the CPUs the process may run on, honoring CPU affinity and cgroup quotas such as a container's `--cpus` limit. The threads exist only while changed files are being parsed.

`backend = "auto"` selects CUDA when available and otherwise uses CPU. `GRAPHMEM_EMBEDDINGS=off` disables embeddings globally. The model is downloaded and loaded on first use (the first `remember`, search, or `reembed`) and cached locally in the Hugging Face hub folder layout under `cache_dir`; an existing cache is read without any network access. `HF_ENDPOINT` (default `https://huggingface.co`) selects the download host. The bearer token comes from `HF_TOKEN`, then the file named by `HF_TOKEN_PATH`, then `$HF_HOME/token` (`HF_HOME` defaults to `$XDG_CACHE_HOME/huggingface`, then `~/.cache/huggingface`); `HF_HUB_DISABLE_IMPLICIT_TOKEN` turns all of them off when it is `1`, `true`, `yes` or `on` (any case). The token goes to the endpoint host only, never to a redirect target on another host, and an https download is never redirected to http. HTTPS certificates are verified against the operating system's trust store, so a corporate CA installed there works; a minimal container needs its `ca-certificates` package. Downloads are written next to the cache and moved into place only once the advertised size matches, with a lock per file under `<cache_dir>/.locks/` so two `gmem` processes do not corrupt each other. `model` and `revision` may only contain letters, digits, `-`, `_`, `.`, `+` and `/` between non-empty names, and never `.` or `..` components; this is checked only while embeddings are enabled. A branch or tag `revision` needs the server to send `X-Repo-Commit`, as Hugging Face does; for a mirror that does not, pin `revision` to a full commit hash. `remember` stores its embeddings in the same transaction, so it fails and stores nothing if the model cannot load or embed. `batch_size` also reads `GRAPHMEM_EMBEDDING_BATCH_SIZE` and the `--embedding-batch-size` flag. Under the same precedence (env > flag > file), the environment wins over the flag and the flag wins over `config.toml`, for one `gmem` run.

Every `[retrieval]` key also reads a `GRAPHMEM_RETRIEVAL_*` environment variable and a matching `--retrieval-*` flag (`--retrieval-damping`, etc.), so values can be swept without editing the file. Resolution is per field: **environment variable > command-line flag > `config.toml` > built-in default**. `seed_temperature` is the one that matters most: raising it flattens ranking toward returning the whole store.

Logs are appended to `~/.graphmem/logs/graphmem.log` (or the corresponding `GRAPHMEM_HOME` directory):

```sh
tail -f ~/.graphmem/logs/graphmem.log
```

## Keeping the model loaded

Every `gmem` call that needs embeddings loads the model, which dominates the time of a search (about 256 ms to 40 ms per search with the default MiniLM model on a CPU, warm cache) and grows with larger models. An optional local server keeps the model in memory:

```sh
gmem server start     # start it detached (no-op if already running)
gmem server status    # model, uptime, idle time; exit 3 if not running
gmem server restart   # pick up a changed model or config.toml
gmem server stop
gmem server run       # foreground, for systemd, launchd or debugging
```

It is never required. When a compatible server (same model, revision, backend and gmem version) is running, `search`, `remember`, `update`, `relate` and `reembed` use it automatically; otherwise they load the model themselves, so nothing breaks if it is missing, stale or stopped. It exits on its own after 5 minutes without requests and keeps its state files in the data directory. It helps most with larger models and many agent calls in a row. Set `GRAPHMEM_SERVER=off` to ignore it, for example when debugging. See the [server reference](cli.md#gmem-server).
