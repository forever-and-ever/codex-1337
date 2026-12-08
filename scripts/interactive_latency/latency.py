"""Private terminal oracle. Launched by run.sh inside a fresh PID/mount/network namespace."""

from __future__ import annotations

import json
import os
import subprocess
import time
import uuid
from collections.abc import Callable
from enum import StrEnum
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen

HOME = Path("/home/probe")
CODEX = HOME / ".codex"
ENDPOINT = "ws://127.0.0.1:41638"
STAMP = "2026-12-01T12:00:00Z"
CONFIG = """model = "gpt-6.2-sol"
model_provider = "fixture"
approval_policy = "never"
[model_providers.fixture]
name = "fixture"
base_url = "http://127.0.0.1:9/v1"
env_key = "MOCK_API_KEY"
wire_api = "responses"
[projects."/home/probe"]
trust_level = "trusted"
"""


class Storage(StrEnum):
    PAGINATED = "paginated"
    FULL = "full"


class Ownership(StrEnum):
    SCOPED = "scoped"
    UNSCOPED = "unscoped"


def seed(label: str, salt: int, count: int, ownership: Ownership) -> str:
    thread = str(uuid.UUID(int=salt))
    rows = []

    def row(kind: str, **payload):
        rows.append(json.dumps({"timestamp": STAMP, "type": kind, "payload": payload}))

    def event(kind: str, **payload):
        row("event_msg", type=kind, **payload)

    row(
        "session_meta",
        id=thread,
        session_id=thread,
        timestamp=STAMP,
        cwd=str(HOME),
        originator="codex",
        cli_version="0.0.0",
        source="cli",
        model_provider="fixture",
    )

    def append_turn(n: int) -> None:
        turn = str(uuid.UUID(int=salt * 1000 + n))
        call, cell = f"exec-{n}", f"cell-{n}"
        user = f"Inspect {label} diagnostic {n:03d}."
        answer = (
            f"{label} inspection {n:03d} complete. "
            + "The second probe agrees with the wrapped diagnostic report. " * 12
            + f"End of inspection {n:03d}."
        )
        event("task_started", turn_id=turn)
        row(
            "response_item",
            type="message",
            role="user",
            content=[{"type": "input_text", "text": user}],
        )
        event("user_message", message=user)

        owner = {
            "threadId": thread,
            "execCallId": call,
            "cellId": cell,
            "startedAtMs": 1796126400000 + 1000 * n,
        }

        def complete(item):
            payload = {
                "type": "item_completed",
                "thread_id": thread,
                "turn_id": turn,
                "completed_at_ms": 1796126400005 + 1000 * n,
                "item": item,
            }
            if ownership is Ownership.SCOPED:
                event("code_mode_owned", owner=owner, payload=payload)
            else:
                row("event_msg", **payload)

        def phase(tag: str, **fields):
            item = {
                "type": "CodeMode",
                "id": f"phase-{len(rows)}",
                "cellId": cell,
                "execCallId": call,
                "createdAt": 1796126400 + n,
                "event": dict(type=tag, **fields),
            }
            complete(item)

        phase(
            "started",
            callId=call,
            script="text(await tools.exec_command({cmd: 'printf diagnostic'}))",
        )
        for child in range(3):
            child_id = f"probe-{n}-{child}"
            phase("toolCall", callId=child_id)
            row(
                "response_item",
                type="function_call",
                name="exec_command",
                call_id=child_id,
                arguments=json.dumps({"cmd": f"printf diagnostic-{n}-{child}"}),
            )
            row(
                "response_item",
                type="function_call_output",
                call_id=child_id,
                output="diagnostic row\n" * 18,
            )
            complete(
                {
                    "type": "CommandExecution",
                    "id": child_id,
                    "command": ["printf", f"diagnostic-{n}-{child}"],
                    "cwd": "file:///home/probe",
                    "parsed_cmd": [],
                    "source": "agent",
                    "status": "completed",
                    "exit_code": 0,
                    "aggregated_output": "diagnostic row\n" * 18,
                }
            )
        complete(
            {
                "type": "FunctionCallOutput",
                "id": f"output-{n}",
                "call_id": call,
                "name": "exec",
                "namespace": "functions",
                "output": f"Report {n}: " + "checksum accepted; " * 30,
            }
        )
        phase("finished", status="completed")
        row(
            "response_item",
            type="message",
            role="assistant",
            content=[{"type": "output_text", "text": answer}],
        )
        event("agent_message", message=answer)
        event("task_complete", turn_id=turn, last_agent_message=answer)

    for n in range(count):
        append_turn(n)
    directory = CODEX / "sessions/2026/12/01"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"rollout-2026-12-01T12-00-00-{thread}.jsonl").write_text(
        "\n".join(rows) + "\n"
    )
    return thread


def tmux(*args: str) -> str:
    return subprocess.check_output(["tmux", "-L", "probe", *args], text=True)


def wait_ready():
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            with urlopen(
                ENDPOINT.replace("ws:", "http:") + "/readyz", timeout=1
            ) as reply:
                if reply.status == 200:
                    return
        except URLError:
            time.sleep(0.01)
    raise TimeoutError("fixture app-server never became ready")


def score(
    session: str, event: Callable[[], object], correct: Callable[[str], bool]
) -> tuple[int, int]:
    start = time.monotonic_ns()
    event()
    while time.monotonic_ns() - start < 20_000_000_000:
        frame = tmux("capture-pane", "-p", "-t", session)
        if correct(frame):
            return start, time.monotonic_ns()
        # The timer runs until the terminal projects the predicate, not until an assumed sleep expires.
        time.sleep(0.001)
    raise TimeoutError(frame)


def resources(pid: int) -> dict:
    status = Path(f"/proc/{pid}/status").read_text().splitlines()
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return {
        "peak_kib": int(
            next(line for line in status if line.startswith("VmHWM:")).split()[1]
        ),
        "cpu_ms": (int(stat[11]) + int(stat[12])) * 1000 / os.sysconf("SC_CLK_TCK"),
    }


def exercise(
    session: str, thread: str, label: str, n: int, server_pid: int, storage: Storage
):
    paged = storage is Storage.PAGINATED
    latest = f"{label} inspection {n - 1:03d} complete."
    user = f"Inspect {label} diagnostic {n - 1:03d}."

    def bottom(frame):
        return latest in frame and user in frame and "Ask Codex" in frame

    def key(name, predicate):
        return score(session, lambda: tmux("send-keys", "-t", session, name), predicate)

    spans = {
        "attach_ms": score(
            session,
            lambda: tmux(
                "new-session",
                "-d",
                "-x",
                "120",
                "-y",
                "38",
                "-s",
                session,
                "codex",
                "resume",
                "--remote",
                ENDPOINT,
                thread,
            ),
            lambda f: bottom(f) and "Code Mode" in f and "▽  Response" in f,
        )
    }
    measured = [
        ("focus_ms", "F4", lambda f: bottom(f) and "enter details" in f),
        (
            "fold_ms",
            "Enter",
            lambda f: user in f and latest not in f and "▷  Response" in f,
        ),
        ("unfold_ms", "Enter", lambda f: bottom(f) and "▽  Response" in f),
        ("leave_focus_ms", "Escape", lambda f: bottom(f) and "enter details" not in f),
        (
            "raw_ms",
            "C-t",
            lambda f: (
                bottom(f)
                and "Called (Code Mode" in f
                and f"Report {n - 1}: checksum accepted" in f
                and (not paged or f"Command printf diagnostic-{n - 1}-" in f)
            ),
        ),
        (
            "scroll_ms",
            "PageUp",
            lambda f: (
                latest not in f
                and "Back to bottom" in f
                and f"{label} inspection {n - (2 if paged else 3):03d} complete." in f
            ),
        ),
        *(
            [
                (
                    "earliest_ms",
                    "C-Home",
                    lambda f: (
                        f"Inspect {label} diagnostic 000." in f
                        and "Earlier messages available." not in f
                    ),
                )
            ]
            if paged
            else []
        ),
        ("latest_ms", "Escape", lambda f: bottom(f) and "Back to bottom" not in f),
    ]
    for metric, name, predicate in measured:
        spans[metric] = key(name, predicate)
    spans["draft_ms"] = key("x", lambda f: "› x" in f and latest in f)
    spans["clear_draft_ms"] = key("BSpace", bottom)
    workers = json.loads(
        subprocess.check_output(["codex", "debug", "ui", "list", "--json"])
    )["workers"]
    if len(workers) != 1:
        raise ValueError(f"expected one fixture TUI worker: {workers}")
    pid = workers[0]["identity"]["pid"]
    dump = json.loads(
        subprocess.check_output(
            ["codex", "debug", "ui", "dump", "--pid", str(pid), "--json"]
        )
    )
    result = {metric: (end - start) / 1e6 for metric, (start, end) in spans.items()}
    result.update(
        phase_ns=spans,
        worker=resources(pid),
        server=resources(server_pid),
        stages=dump["stages"],
    )
    tmux("kill-session", "-t", session)
    return result


def main():
    turns = int(os.environ["PROBE_TURNS"])
    if not 6 <= turns <= 999 or Path.home() != HOME or os.getpid() not in {1, 2}:
        raise RuntimeError("expected the run.sh fixture namespace and 6–999 turns")
    CODEX.mkdir()
    (CODEX / "config.toml").write_text(CONFIG)
    ownership = Ownership(os.environ["PROBE_OWNERSHIP"])
    alpha = seed("Alpha", 12345, turns, ownership)
    beta = seed("Bravo", 23456, turns, ownership)
    storage = Storage(os.environ["PROBE_STORAGE"])
    if storage is Storage.PAGINATED:
        report = json.loads(
            subprocess.check_output(["codex", "migrate-rollouts", "--apply", "--json"])
        )
        migrated = {
            entry["thread_id"]
            for entry in report["outcomes"]
            if entry["status"] == "migrated"
        }
        if migrated != {alpha, beta}:
            raise ValueError(f"fixture history not paginated: {report}")
    tmux("new-session", "-d", "-s", "anchor", "sleep", "infinity")
    with subprocess.Popen(
        ["codex", "app-server", "--listen", ENDPOINT], stdout=subprocess.DEVNULL
    ) as server:
        try:
            wait_ready()
            result = {}
            for session, thread, label in (("a", alpha, "Alpha"), ("b", beta, "Bravo")):
                result[label] = exercise(
                    session, thread, label, turns, server.pid, storage
                )
            print(json.dumps(result))
        finally:
            server.terminate()


if __name__ == "__main__":
    main()
