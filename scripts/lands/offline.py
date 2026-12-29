#!/usr/bin/python3 -SB
"""Staging payload. Bring up the private receipt peer before starting the worker."""

import os
import socket
import subprocess
import sys
from functools import partial
from pathlib import Path

from model import reply
from websockets.sync.server import serve


def seed(path: Path, text: str) -> None:
    try:
        with path.open("x") as stream:
            stream.write(text)
    except FileExistsError:
        if path.is_symlink() or path.read_text() != text:
            raise SystemExit(f"Refusing a non-fixture profile: {path.name}") from None


def start() -> None:
    profile = Path(os.environ["CODEX_HOME"])
    if profile != Path.home() / ".codex-staging":
        raise SystemExit("Expected a separate staging profile")
    seed(
        profile / "config.toml",
        f"""model = "gpt-6.3-astra"
model_provider = "openai"
openai_base_url = "http://127.0.0.1:16328/v1"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false
approval_policy = "on-request"
sandbox_mode = "workspace-write"
[projects."{Path.home()}/programming"]
trust_level = "trusted"
""",
    )
    seed(profile / "auth.json", '{"OPENAI_API_KEY":"synthetic-key"}')
    with socket.create_server(("127.0.0.1", 16328)) as listener:
        fd = listener.fileno()
        # systemd owns both processes. Never share the operator socket on stdin.
        subprocess.Popen(
            [sys.executable, "-SB", __file__, str(fd)],
            stdin=subprocess.DEVNULL,
            pass_fds=(fd,),
        )
    os.execl("/opt/bin/backend", "codex-land-server")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        start()
    else:
        with (
            socket.socket(fileno=int(sys.argv[1])) as sock,
            serve(partial(reply, trial=False), sock=sock) as server,
        ):
            server.serve_forever()
