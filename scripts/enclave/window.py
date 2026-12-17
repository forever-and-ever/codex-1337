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


def main() -> None:
    sys.path.insert(0, str(ROOT))
    from settings import Settings

    display = os.environ.get("DISPLAY", "")
    if (
        sys.argv[1:] not in ([], ["--login"])
        or os.getuid() == 0
        or os.getuid() != os.geteuid()
        or not re.fullmatch(r":[0-9]+(?:\.[0-9]+)?", display)
        or any(k in os.environ for k in ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"))
    ):
        sys.exit("Run codex --enclave from your local X11 desktop.")
    config = Settings.load(ROOT)
    if sys.argv[1:]:
        if not os.isatty(0) or not os.isatty(1):
            sys.exit("A login terminal is required.")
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
    title = f"Codex · offline · disposable · {config.idle_minutes}m idle"
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.chdir("/")
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    os.execve(
        "/usr/bin/alacritty",
        [
            "alacritty",
            "--config-file",
            str(ROOT / "terminal.toml"),
            "--title",
            title,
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
