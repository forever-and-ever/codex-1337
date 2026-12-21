#!/usr/bin/python3 -ISB
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Open the login terminal. Authentication belongs to su, never to Codex."""

import os
import re
import resource
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def foreground_terminal() -> bool:
    try:
        return (
            all(os.isatty(fd) for fd in range(3))
            and len({os.ttyname(fd) for fd in range(3)}) == 1
            and os.tcgetpgrp(0) == os.getpgrp()
        )
    except OSError:
        return False


def main() -> None:
    sys.path.insert(0, str(ROOT))
    from settings import Settings

    display = os.environ.get("DISPLAY", "")
    if (
        sys.argv[1:] not in ([], ["--login"])
        or not os.getuid()
        or os.getuid() != os.geteuid()
    ):
        sys.exit("Run codex --enclave as your ordinary user.")
    # SSH selects the terminal, never the account or authentication policy.
    ssh = any(k in os.environ for k in ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"))
    if not ssh and not re.fullmatch(r":[0-9]+(?:\.[0-9]+)?", display):
        sys.exit("Run codex --enclave on a local X11 desktop or in an SSH terminal.")
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.chdir("/")
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    if ssh or sys.argv[1:]:
        if not foreground_terminal():
            sys.exit(
                "Use an interactive foreground terminal. For SSH, allocate a PTY with -t."
            )
        config = Settings.load(ROOT)
        print(f"Offline Codex · sign in as {config.account}", flush=True)
        os.execve(
            "/usr/bin/su",
            ["su", "--login", "--pty", config.account],
            {"PATH": "/usr/bin", "LANG": "C.UTF-8", "TERM": "xterm-256color"},
        )
    env = {
        "PATH": "/usr/bin",
        "LANG": "C.UTF-8",
        "DISPLAY": display,
        "HOME": str(Path.home()),
        "WINIT_UNIX_BACKEND": "x11",
    }
    for name in ("XAUTHORITY", "XDG_RUNTIME_DIR"):
        if name in os.environ:
            env[name] = os.environ[name]
    os.execve(
        "/usr/bin/alacritty",
        [
            "alacritty",
            "--config-file",
            str(ROOT / "terminal.toml"),
            "--title",
            "Codex · Enclave",
            "--class",
            "CodexEnclave",
            "-e",
            str(ROOT / "window.py"),
            "--login",
        ],
        env,
    )


if __name__ == "__main__":
    main()
