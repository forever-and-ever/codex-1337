"""Exercise the built planner over the controller socket; never request privileges."""

import json
import os
import pwd
import socket
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

import desktop
import provision


def check(condition: object) -> None:
    if not condition:
        raise RuntimeError("land creation invariant failed")


def exchange(action: dict) -> dict:
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(15)
        client.connect(str(desktop.HOME / "create"))
        client.sendall(json.dumps(action).encode())
        client.shutdown(socket.SHUT_WR)
        with client.makefile("rb") as stream:
            return json.loads(stream.read())


def exercise(home: Path, binary: Path) -> None:
    desktop.HOME = desktop.FACTORY = home
    desktop.PACKAGE = home / ("7" * 64)
    desktop.ROSTER = home / "roster.json"
    (desktop.PACKAGE / "bin").mkdir(parents=True)
    (desktop.PACKAGE / "bin/codex-land").symlink_to(binary)
    (home / "site.json").touch()
    (home / "provision.py").touch()
    before = provision.encoded(
        [{"id": "5" * 24, "label": "one", "address": "local", "directory": "/work"}]
    )
    desktop.ROSTER.write_bytes(before)
    request = {
        "name": "CAD",
        "providers": {"chatgpt": True, "openrouter": False, "claude": False},
        "git": "none",
        "depot": ["lsp"],
    }
    plans = []
    real_run = subprocess.run
    site = provision.Site(
        pwd.getpwuid(os.getuid()).pw_name,
        "/opt/control",
        "Example",
        "test@example.net",
        "test",
        "test.toml",
        "/etc/example.nft",
        "guard.service",
        "/opt/example/offline",
    )

    def simulate(argv, **options):
        if argv[0] == desktop.PACKAGE / "bin/codex-land":
            return real_run(argv, **options)
        check(argv[0] == home / ".local/bin/codex-sudo" and argv[-9] == "create")
        plan = provision.Plan(*argv[-8:])
        check(
            plan.git == request["git"]
            and plan.scope == request["providers"]
            and plan.workers == ["lsp"]
        )
        check(
            plan.factory == provision.sha(b"") and plan.release == desktop.PACKAGE.name
        )
        plans.append(plan)
        # A cancelled dialog, a zero exit without publication, and a real commit.
        if len(plans) >= 3:
            updated = plan.roster_after(before)
            provision.replace(desktop.ROSTER, before, updated, 0o600)
        return subprocess.CompletedProcess(argv, int(len(plans) == 1), b"")

    with (
        socket.socket(socket.AF_UNIX) as server,
        patch.object(desktop.subprocess, "run", simulate),
    ):
        server.bind(str(home / "create"))
        server.listen()
        threading.Thread(target=desktop.setup, args=(server,), daemon=True).start()
        for _ in range(2):
            check(exchange({"create": request})["status"] == "error")
            check(desktop.ROSTER.read_bytes() == before)
        check(
            exchange({"open": {"id": plans[0].identity, "name": request["name"]}})[
                "status"
            ]
            == "error"
        )
        request["git"] = "developer"
        reply = exchange({"create": request})
        check(reply == {"status": "ready", "id": plans[-1].identity})
        check(
            json.loads(desktop.ROSTER.read_bytes())
            == [*json.loads(before), plans[-1].route]
        )
        check(exchange({"create": request})["status"] == "error" and len(plans) == 3)
    for plan in (plans[0], plans[-1]):
        files = provision.units(site, plan, 707, 708)
        worker = files[f"codex-land-{plan.identity}.service"]
        check(("/etc/codex-github" in worker) == (plan.git == "developer"))
        check(
            "/run/codex-land-install" in worker
            and "--releases" not in "".join(files.values())
        )
        try:
            plan.roster_after(desktop.ROSTER.read_bytes())
        except provision.Refused:
            pass
        else:
            raise RuntimeError("stale offer accepted")
    original = b'# keep my comments\n[another]\nid = "other"\n'
    updated = plans[-1].append_choices(original)
    check(updated.startswith(original) and b"skills = []" in updated)
    try:
        plans[-1].append_choices(updated)
    except provision.Refused:
        pass
    else:
        raise RuntimeError("reused a prior installation's settings")
    # A later host check fails. Remove only the fresh files, restoring prior choices.
    with ExitStack() as rollback:
        scope = home / "scope"
        provision.stage(rollback, scope, plans[-1].access)
        provision.stage(rollback, home / "site.json", b"new", before=b"")
    check(not scope.exists() and not (home / "site.json").read_bytes())


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir=os.environ.get("XDG_RUNTIME_DIR")) as temp:
        exercise(Path(temp), Path(sys.argv[1]).resolve(strict=True))
    print("Land creation: approval, commit, stale roster and grant boundaries passed.")
