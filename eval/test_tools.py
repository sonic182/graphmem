"""Check delivered tool output through real Strands tool execution."""

import json
import sys
from argparse import Namespace
from pathlib import Path

import pytest

import harness
from budget import RunBudget
from conftest import ScriptedModel, model_turn
from tools import MAX_CHARS, RunMetrics, warm_code_index


def fake_gmem(tmp_path: Path, *, stdout: str = "", stderr: str = "", exit_code: int = 0) -> Path:
    """Write a stand-in `gmem` that records its argv, cwd and env, then answers."""
    log = tmp_path / "calls.jsonl"
    script = tmp_path / "gmem"
    script.write_text(
        f"#!{sys.executable}\n"
        "import json, os, sys\n"
        f"open({str(log)!r}, 'a').write(json.dumps({{'argv': sys.argv[1:], 'cwd': os.getcwd(), "
        "'home': os.environ['GRAPHMEM_HOME'], 'max_files': os.environ['GRAPHMEM_CODE_MAX_FILES']}) "
        "+ '\\n')\n"
        f"sys.stdout.write({stdout!r})\n"
        f"sys.stderr.write({stderr!r})\n"
        f"sys.exit({exit_code})\n"
    )
    script.chmod(0o755)
    return script


def recorded_calls(tmp_path: Path) -> list[dict]:
    return [json.loads(line) for line in (tmp_path / "calls.jsonl").read_text().splitlines()]


@pytest.mark.parametrize("status", ["success", "error"])
def test_gmem_output_has_one_cap_before_the_next_model_call(
    monkeypatch: pytest.MonkeyPatch, eval_args: Namespace, tmp_path: Path, status: str
) -> None:
    body = "HEAD" + "a" * MAX_CHARS + "\n" + "b" * MAX_CHARS + "TAIL"
    is_success = status == "success"
    eval_args.gmem = fake_gmem(
        tmp_path,
        stdout=body if is_success else "",
        stderr="" if is_success else body,
        exit_code=0 if is_success else 1,
    )
    model = ScriptedModel(
        [
            model_turn(
                "Find imports.",
                stop_reason="tool_use",
                tool_name="code_outline",
                tool_input={"path": "src/setup.ts", "depth": 0},
            ),
            model_turn('["real"]'),
        ]
    )
    monkeypatch.setattr(harness, "LiteLLMModel", lambda **kwargs: model)

    record = harness.run_once(
        eval_args,
        {"id": "imports-001", "prompt": "Find imports."},
        "gmem",
        1,
        {"imports-001": {"specifiers": ["real"]}},
    )

    assert record.error is None
    delivered = next(
        block["toolResult"]
        for message in model.requests[1]
        for block in message["content"]
        if "toolResult" in block
    )
    text = "".join(part["text"] for part in delivered["content"])
    assert delivered["status"] == status
    assert text.startswith("HEAD" if is_success else "Error: RuntimeError - HEAD")
    assert text.endswith("TAIL")
    assert "characters truncated" in text
    assert len(text) == MAX_CHARS
    assert record.tool_output_chars == MAX_CHARS
    assert record.source_lines_read == 0
    assert recorded_calls(tmp_path)[0]["argv"] == [
        "code",
        "outline",
        "--offset",
        "0",
        "--limit",
        "200",
        "--depth",
        "0",
        "--",
        "src/setup.ts",
    ]


def test_gmem_tools_run_the_cli_in_the_checkout_with_the_old_defaults(
    monkeypatch: pytest.MonkeyPatch, eval_args: Namespace, tmp_path: Path
) -> None:
    eval_args.gmem = fake_gmem(tmp_path, stdout="ok\n")
    monkeypatch.setattr(harness, "LiteLLMModel", lambda **kwargs: ScriptedModel([]))
    agent = harness.build_agent(
        eval_args,
        eval_args.repo,
        "gmem",
        RunMetrics(),
        RunBudget(eval_args.matrix_budget, 17099, 8192),
    )
    try:
        results = [
            agent.tool.find_symbol(query="-odd", kind="function"),
            agent.tool.code_imports(path="a.ts", offset=5, limit=10),
            agent.tool.code_diff(base="main"),
            agent.tool.code_outline(path="a.ts", limit=0),
        ]
    finally:
        agent.shutdown()

    assert [result["status"] for result in results] == ["success"] * 3 + ["error"]
    assert "limit must be between 1 and 500" in results[3]["content"][0]["text"]
    calls = recorded_calls(tmp_path)
    assert [call["argv"] for call in calls] == [
        ["code", "find", "--limit", "20", "--kind", "function", "--", "-odd"],
        ["code", "imports", "--offset", "5", "--limit", "10", "--", "a.ts"],
        ["code", "diff", "--limit", "200", "--", "main", "HEAD"],
    ]
    assert {call["cwd"] for call in calls} == {str(eval_args.repo.resolve())}
    assert {call["home"] for call in calls} == {str(eval_args.gmem_home)}
    assert {call["max_files"] for call in calls} == {"100"}
    assert results[0]["content"][0]["text"] == "ok"


def test_file_metrics_count_only_visible_numbered_lines(
    monkeypatch: pytest.MonkeyPatch, eval_args: Namespace
) -> None:
    (eval_args.repo / "large.txt").write_text("\n".join("x" * 1000 for _ in range(2000)))
    monkeypatch.setattr(harness, "LiteLLMModel", lambda **kwargs: ScriptedModel([]))
    metrics = RunMetrics()
    budget = RunBudget(eval_args.matrix_budget, 17099, eval_args.max_tokens)
    agent = harness.build_agent(eval_args, eval_args.repo, "control", metrics, budget)
    try:
        result = agent.tool.read_file(path="large.txt")
    finally:
        agent.shutdown()
    text = result["content"][0]["text"]
    visible_lines = [
        line
        for line in text.splitlines()
        if "\t" in line and line.partition("\t")[0].strip().isdigit()
    ]

    assert metrics.source_lines_read == len(visible_lines)
    assert len(text) == MAX_CHARS
    assert 0 < len(visible_lines) < 2000
    assert metrics.tool_output_chars == len(text)
    assert metrics.file_reads == 1


def test_file_tool_rejects_a_symlink_outside_the_repository(
    monkeypatch: pytest.MonkeyPatch, eval_args: Namespace, tmp_path: Path
) -> None:
    outside = tmp_path.parent / f"{tmp_path.name}-outside.txt"
    outside.write_text("not repository content")
    (eval_args.repo / "link.txt").symlink_to(outside)
    monkeypatch.setattr(harness, "LiteLLMModel", lambda **kwargs: ScriptedModel([]))
    metrics = RunMetrics()
    budget = RunBudget(eval_args.matrix_budget, 17099, eval_args.max_tokens)
    agent = harness.build_agent(eval_args, eval_args.repo, "control", metrics, budget)
    try:
        result = agent.tool.read_file(path="link.txt")
    finally:
        agent.shutdown()
        outside.unlink()

    assert "outside the repository" in result["content"][0]["text"]
    assert "not repository content" not in result["content"][0]["text"]
    assert metrics.source_lines_read == 0


def test_shell_metrics_exclude_exit_metadata(
    monkeypatch: pytest.MonkeyPatch, eval_args: Namespace
) -> None:
    monkeypatch.setattr(harness, "LiteLLMModel", lambda **kwargs: ScriptedModel([]))
    metrics = RunMetrics()
    budget = RunBudget(eval_args.matrix_budget, 17099, eval_args.max_tokens)
    agent = harness.build_agent(eval_args, eval_args.repo, "control", metrics, budget)
    try:
        result = agent.tool.shell(command="printf 'one\\ntwo\\n'")
    finally:
        agent.shutdown()

    assert result["content"][0]["text"] == "one\ntwo\n[exit 0]"
    assert metrics.source_lines_read == 2
    assert metrics.tool_output_chars == len(result["content"][0]["text"])


def test_warm_code_index_indexes_the_checkout_with_the_run_environment(
    eval_args: Namespace, tmp_path: Path
) -> None:
    gmem = fake_gmem(tmp_path)
    warm_code_index(gmem, eval_args.repo, eval_args.gmem_home, 7)

    (call,) = recorded_calls(tmp_path)
    assert call["argv"] == ["code", "index", str(eval_args.repo)]
    assert call["home"] == str(eval_args.gmem_home)
    assert call["max_files"] == "7"

    failing = fake_gmem(tmp_path, stderr="boom", exit_code=1)
    with pytest.raises(RuntimeError, match="boom"):
        warm_code_index(failing, eval_args.repo, eval_args.gmem_home, 7)
