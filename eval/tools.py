"""Tools of the benchmark variants: shell and file reads, plus gmem code lookups.

``shell`` and ``read_file`` are intentionally small and identical for every
variant; the gmem variants add four tools that run ``gmem code`` in the
checkout. Each tool records what the agent actually ingested (output
characters and source lines) into a per-run :class:`RunMetrics`, and every
result is truncated the way a real coding harness truncates tool output.
"""

from __future__ import annotations

import os
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

from strands import tool
from strands.hooks import AfterToolCallEvent, HookProvider, HookRegistry

MAX_CHARS = 50_000
MAX_LINES = 2_000
CODE_TIMEOUT_SECONDS = 300  # a first index of a large checkout takes about a minute


@dataclass
class RunMetrics:
    """What the agent read during one run, independent of the model."""

    tool_output_chars: int = 0
    source_lines_read: int = 0
    shell_calls: int = 0
    file_reads: int = 0
    tool_chars: dict[str, int] = field(default_factory=dict)

    def record(self, name: str, text: str) -> None:
        self.tool_output_chars += len(text)
        self.tool_chars[name] = self.tool_chars.get(name, 0) + len(text)


def truncate(text: str, max_chars: int = MAX_CHARS) -> str:
    """Keep the head and tail of long output, like a real agent harness."""
    if len(text) <= max_chars:
        return text
    marker = "\n…characters truncated…\n"
    if max_chars <= len(marker):
        return text[:max_chars]
    available = max_chars - len(marker)
    head = (available + 1) // 2
    tail = available - head
    return text[:head] + marker + (text[-tail:] if tail else "")


class ToolOutputHook(HookProvider):
    """Cap and measure all delivered tool text."""

    def __init__(self, metrics: RunMetrics) -> None:
        self.metrics = metrics

    def register_hooks(self, registry: HookRegistry, **kwargs: object) -> None:
        registry.add_callback(AfterToolCallEvent, self.after_tool_call)

    def after_tool_call(self, event: AfterToolCallEvent) -> None:
        content = event.result.get("content", [])
        text_blocks = [part["text"] for part in content if "text" in part]
        if not text_blocks:
            return
        text = truncate("\n".join(text_blocks))
        # Apply one cap to the entire result, not independently to each
        # text block. Preserve non-text content and result status/identity.
        event.result["content"] = [
            {"text": text},
            *(part for part in content if "text" not in part),
        ]
        name = event.tool_use["name"]
        self.metrics.record(name, text)
        if name == "read_file":
            self.metrics.source_lines_read += sum(
                bool(re.match(r"^\s*\d+\t", line)) for line in text.splitlines()
            )
        elif name == "shell" and not text.startswith("command timed out after"):
            self.metrics.source_lines_read += sum(
                not line.startswith(("[exit ", "…characters truncated…"))
                for line in text.splitlines()
            )


def make_tools(repo: Path, metrics: RunMetrics) -> list:
    """Build the two shared tools bound to ``repo`` and ``metrics``."""

    @tool
    def shell(command: str, timeout_seconds: int = 120) -> str:
        """Run a shell command from the repository root and return its output.

        Use this for search and history: `rg`, `grep`, `find`, `sed`, `git
        diff`, `git show`, `git log`, and similar. The combined stdout and
        stderr are returned, followed by the exit code. Long output is
        truncated.

        Args:
            command: The shell command to run.
            timeout_seconds: Kill the command after this many seconds.
        """
        metrics.shell_calls += 1
        try:
            completed = subprocess.run(
                ["bash", "-lc", command],
                cwd=repo,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=timeout_seconds,
            )
        except subprocess.TimeoutExpired:
            result = f"command timed out after {timeout_seconds}s"
            return result
        body = completed.stdout
        if completed.stderr:
            body += ("\n" if body else "") + completed.stderr
        separator = "" if not body or body.endswith("\n") else "\n"
        result = truncate(f"{body}{separator}[exit {completed.returncode}]")
        return result

    @tool
    def read_file(path: str, start_line: int = 1, end_line: int = 0) -> str:
        """Read a file (or a line range) from the repository, with line numbers.

        Args:
            path: File path relative to the repository root.
            start_line: First line to return (1-based).
            end_line: Last line to return, or 0 for the end of the file.
        """
        metrics.file_reads += 1
        target = (repo / path).resolve()
        if repo.resolve() not in target.parents and target != repo.resolve():
            result = f"error: {path} is outside the repository"
            return result
        try:
            lines = target.read_text(errors="replace").splitlines()
        except OSError as error:
            result = f"error: cannot read {path}: {error}"
            return result
        start = max(1, start_line)
        end = len(lines) if end_line <= 0 else min(end_line, len(lines))
        selected = lines[start - 1 : end]
        truncated_note = ""
        if len(selected) > MAX_LINES:
            selected = selected[:MAX_LINES]
            truncated_note = f"\n…truncated at {MAX_LINES} lines…"
        numbered = "\n".join(f"{start + offset:>6}\t{line}" for offset, line in enumerate(selected))
        result = truncate(numbered + truncated_note)
        return result

    return [shell, read_file]


def code_environment(gmem_home: Path, max_files: int) -> dict[str, str]:
    return os.environ | {
        "GRAPHMEM_HOME": str(gmem_home),
        "GRAPHMEM_CODE_MAX_FILES": str(max_files),
    }


def warm_code_index(gmem: Path, repo: Path, gmem_home: Path, max_files: int) -> None:
    """Index ``repo`` once, so concurrent runs do not each wait on a cold index."""
    completed = subprocess.run(
        [str(gmem), "code", "index", str(repo)],
        cwd=repo,
        env=code_environment(gmem_home, max_files),
        capture_output=True,
        text=True,
        errors="replace",
        timeout=CODE_TIMEOUT_SECONDS,
    )
    if completed.returncode != 0:
        raise RuntimeError(f"gmem code index failed: {completed.stderr.strip()}")


def make_gmem_tools(gmem: Path, repo: Path, gmem_home: Path, max_files: int) -> list:
    """Build the gmem code tools: each one runs `gmem code <command>` in ``repo``.

    Names, arguments and defaults match the former MCP tools, so the agent
    sees the same interface and, since both print the same text, the same
    output. Bad arguments and non-zero exits come back as tool errors.
    """
    env = code_environment(gmem_home, max_files)

    def run(command: str, options: list[str], *positionals: str) -> str:
        completed = subprocess.run(
            [str(gmem), "code", command, *options, "--", *positionals],
            cwd=repo,
            env=env,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=CODE_TIMEOUT_SECONDS,
        )
        if completed.returncode != 0:
            message = completed.stderr.strip() or f"exited {completed.returncode}"
            raise RuntimeError(message)
        return completed.stdout.rstrip("\n")

    def page(name: str, value: int | None, default: int, high: int) -> str:
        value = default if value is None else value
        if not 1 <= value <= high:
            raise ValueError(f"{name} must be between 1 and {high}")
        return str(value)

    @tool
    def find_symbol(query: str, kind: str | None = None, limit: int | None = None) -> str:
        """Find definitions by name in the checkout, exact names first.

        Returns one `path:start-end<TAB>kind name[<TAB>in parent][<TAB>signature]`
        line per match (1-based lines), then `<n> of <total> matches` when
        limit cut matches off. Matching ignores case and also finds names
        ending in `.query` and prefixes. Imports and HEEx usages are returned
        only for kind `import`, `component`, `slot` or `expression`. No
        matches returns empty text.

        Args:
            query: Symbol name, name prefix or last name segments, e.g. "fetch_user".
            kind: Optional kind filter, e.g. "function", "class", "module", "import".
            limit: Maximum matches, 1 to 100 (default 20).
        """
        options = ["--limit", page("limit", limit, 20, 100)]
        return run("find", [*options, *(["--kind", kind] if kind else [])], query)

    @tool
    def code_outline(
        path: str, depth: int | None = None, offset: int | None = None, limit: int | None = None
    ) -> str:
        """List the definitions in one source file: modules, classes, functions, imports.

        Returns a `path<TAB>language<TAB>coverage` line, then one
        `start-end<TAB>kind name[<TAB>signature]` line per symbol, indented two
        spaces per nesting level, and `next_offset <n> of <total>` when more
        symbols follow.

        Args:
            path: File to outline, relative to the repository root.
            depth: Deepest nesting level: 0 for top-level symbols only. Omit for all.
            offset: Index of the first symbol to return (default 0).
            limit: Maximum symbols, 1 to 500 (default 200).
        """
        options = ["--offset", str(offset or 0), "--limit", page("limit", limit, 200, 500)]
        return run("outline", [*options, *([] if depth is None else ["--depth", str(depth)])], path)

    @tool
    def code_imports(path: str, offset: int | None = None, limit: int | None = None) -> str:
        """List the imports declared in one source file, without resolving them.

        Returns a `path<TAB>language<TAB>coverage` line, one `start-end<TAB>name`
        line per import, and `next_offset <n> of <total>` when more follow.
        Only import forms the parser recognises are listed.

        Args:
            path: File whose imports are listed, relative to the repository root.
            offset: Index of the first import to return (default 0).
            limit: Maximum imports, 1 to 500 (default 200).
        """
        options = ["--offset", str(offset or 0), "--limit", page("limit", limit, 200, 500)]
        return run("imports", options, path)

    @tool
    def code_diff(base: str, head: str | None = None, limit: int | None = None) -> str:
        """List the definitions added, removed or modified between two Git revisions.

        `base` is compared through its merge base with `head`, as in a pull
        request. Returns a `merge base <sha> head <sha>` line, then per changed
        file a `path<TAB>status` line and one `  <+|-|~> start-end<TAB>kind name`
        line per symbol. Structural, not semantic: a rename is a removal plus
        an addition.

        Args:
            base: Base revision, e.g. "main" or "HEAD~1".
            head: Head revision (default "HEAD").
            limit: Maximum changed files, 1 to 1000 (default 200).
        """
        return run("diff", ["--limit", page("limit", limit, 200, 1000)], base, head or "HEAD")

    return [find_symbol, code_outline, code_imports, code_diff]


def make_skill_tool(skills_dir: Path, metrics: RunMetrics):
    """Build a tool that loads a skill's markdown on demand.

    This mirrors the Pi plugin's skill discovery: the model sees the skill
    names up front and pulls the full instructions only when it wants them.
    """

    @tool
    def skill(name: str) -> str:
        """Load the full instructions of a Graphmem skill by name.

        Available skills are `graphmem-code-analysis` (which gmem code tool to
        use for a task and how to read its output) and `graphmem-for-dev`
        (the memory contract).

        Args:
            name: The skill directory name, for example "graphmem-code-analysis".
        """
        available = sorted(
            path.name for path in skills_dir.iterdir() if (path / "SKILL.md").is_file()
        )
        target = skills_dir / name / "SKILL.md"
        if not target.is_file():
            result = f"error: no skill {name!r}; available: {', '.join(available)}"
            return result
        result = truncate(target.read_text(errors="replace"))
        return result

    return skill
