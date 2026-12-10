# Editor plugins

Plugins add Graphmem's memory and code-navigation skills, and session guidance. Agents run the
`gmem` CLI from the shell; the guidance text lives once in `plugin/guidance.js`. The commands in it assume a POSIX shell (Git Bash on Windows).

Claude Code and Codex need [`gmem` installed](../README.md#install) and
Node.js on `PATH`. Pi and OpenCode can also use a package-local binary.
Installing the npm package or loading a plugin does not download a binary.
Only the `graphmem` command (for example `npx -y @sonic182/graphmem version`)
downloads it, on its first run.

## Faster recalls (optional)

Agents call `gmem search` from the shell, and each call loads the embedding
model. To keep it resident, run `gmem server start` yourself, for example from
a SessionStart hook or your shell profile. It is idempotent and the server exits
after 5 minutes idle. Plugins never start it, and the guidance does not mention
it. See [Keeping the model loaded](setup.md#keeping-the-model-loaded).

## Claude Code

```sh
claude plugin marketplace add sonic182/graphmem
claude plugin install graphmem@graphmem
```

Alternatively, inside Claude Code, open `/plugins`, go to the marketplace menu,
and add `sonic182/graphmem`. Then select `graphmem` in the plugin list and install it.

Check that `gmem version` runs in your shell. The session hook injects guidance
only when it does, and the `GRAPHMEM: memory guidance active` line confirms it.
Without a working `gmem`, session start shows one `gmem not found` line and
injects nothing; subagents get nothing either.

To keep Graphmem as your only memory store, add this to your shell profile:

```sh
export CLAUDE_CODE_DISABLE_AUTO_MEMORY=1
```

Update the binary separately and refresh the plugin with
`claude plugin marketplace update graphmem`.

<details>
<summary>Install from a local checkout</summary>

```sh
cargo install --locked --features code --path .
claude plugin marketplace add ./
claude plugin install graphmem@graphmem
```

Keep the `./` prefix. Re-run Cargo installation after pulling binary changes.

</details>

## Codex

```sh
codex plugin marketplace add sonic182/graphmem
codex plugin add graphmem@graphmem
```

Review and trust the Graphmem hooks in `/hooks`, then start a new thread.
Check that `gmem version` runs in your shell; the hooks inject guidance only
when it does.

<details>
<summary>Install from a local checkout</summary>

```sh
just install-codex-plugin
```

Use `just install-codex-plugin true` for CUDA; `nvcc` must be on `PATH`.

</details>

## OpenCode

```sh
opencode plugin @sonic182/graphmem --global
```

If no binary is available, run the absolute installer command printed by the
plugin, then restart OpenCode. The command uses Node.js 18+; `bun` also works.
Guidance is added only when a working `gmem` binary resolves.

<details>
<summary>Install from GitHub or a local checkout</summary>

```sh
opencode plugin graphmem@git+https://github.com/sonic182/graphmem.git#master --global
```

Use this explicit URL form; the `github:` shorthand has cache/path issues.
Replace `master` with a commit to pin a version; add `--force` to update.

From a checkout:

```sh
cargo install --locked --features code --path .
opencode plugin ./ --global
```

Restart OpenCode after plugin changes.

</details>

## pi

```sh
pi install npm:@sonic182/graphmem
```

On startup, Pi reuses an existing binary or offers **Download**, **Use existing
executable**, or **Not now**. Downloads are approved explicitly, verified, and
cached by package version. Unsupported platforms need a source build.

To retry setup or choose an executable:

```text
/graphmem-setup
/graphmem-setup /absolute/path/to/gmem
```

Guidance is added once setup finds a working binary. If the binary is not on
`PATH` (a downloaded or `/graphmem-setup <path>` executable), the guidance tells
agents to run it by its absolute path.

After updates, restart Pi or run `/reload`. Approve the new version's binary
download or keep using your native executable. Uninstall with
`pi remove npm:@sonic182/graphmem`.

<details>
<summary>Headless setup</summary>

Headless modes print an absolute installer command instead of prompting.
Run it and restart Pi. To install the package from a checkout, run
`pi install ./`.

</details>
