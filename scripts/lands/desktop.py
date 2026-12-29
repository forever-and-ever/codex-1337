#!/usr/bin/python3 -ISB
"""Launch the trusted terminal. A click may open a URL or view one project file."""

import json
import os
import re
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import urllib.parse
from pathlib import Path

PACKAGE = Path(__file__).resolve().parent.parent
HOME = Path.home()
VIEWS = HOME / "programming/lands"
MAX_SOURCE = 16 * 1024 * 1024


def snapshot(directory: Path, relative: Path) -> bytes:
    """Resolve beneath a mapped view. Never hand a live land path to an interpreter."""
    if (
        relative.is_absolute()
        or not relative.parts
        or ".." in relative.parts
        or subprocess.run(
            ["/usr/bin/mountpoint", "-q", "--", directory], check=False
        ).returncode
        != 0
    ):
        raise ValueError("not a mounted project")
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY
    handle = os.open(directory, flags)
    try:
        for part in relative.parts[:-1]:
            nested = os.open(part, flags, dir_fd=handle)
            os.close(handle)
            handle = nested
        fd = os.open(
            relative.name,
            os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY,
            dir_fd=handle,
        )
    finally:
        os.close(handle)
    with os.fdopen(fd, "rb") as source:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("not a file")
        data = source.read(MAX_SOURCE + 1)
    if len(data) > MAX_SOURCE or b"\0" in data:
        raise ValueError("not a small text file")
    data.decode("utf-8")
    return data


def view(data: bytes, line: str, runtime: Path) -> None:
    with tempfile.NamedTemporaryFile(dir=runtime, suffix=".txt") as file:
        file.write(data)
        file.flush()
        env = {k: v for k, v in os.environ.items() if not k.startswith("LESS")}
        env["LESSSECURE"] = "1"
        subprocess.run(
            [
                "/usr/bin/alacritty",
                "--title",
                "Codex · source",
                "-e",
                "/usr/bin/less",
                f"+{line}",
                "--",
                file.name,
            ],
            env=env,
            cwd=HOME,
            stdin=subprocess.DEVNULL,
            check=False,
        )


def follow(request: bytes, routes: dict[str, tuple[Path, Path]], runtime: Path) -> None:
    installation, target = json.loads(request)
    if not isinstance(target, str) or not target.isprintable():
        raise ValueError("invalid address")
    url = urllib.parse.urlsplit(target)
    if (
        url.scheme in {"https", "http"}
        and url.hostname
        and target.lower().startswith(("http://", "https://"))
    ):
        opener = subprocess.Popen(
            ["/usr/bin/xdg-open", target],
            cwd=HOME,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        threading.Thread(target=opener.wait, daemon=True).start()
        return
    if url.scheme != "file" or url.netloc or url.query or installation not in routes:
        raise ValueError("not an installed project")
    root, directory = routes[installation]
    path = urllib.parse.unquote(url.path, errors="strict")
    matched = re.fullmatch(r"(.+?)(?:(:|#L)([0-9]{1,8})(?::[0-9]+)?)?", path)
    if not matched:
        raise ValueError("invalid source location")
    path, _, line = matched.groups()
    data = snapshot(directory, Path(path).relative_to(root))
    threading.Thread(
        target=view, args=(data, line or "1", runtime), daemon=True
    ).start()


def serve(
    listener: socket.socket, routes: dict[str, tuple[Path, Path]], runtime: Path
) -> None:
    while True:
        try:
            client, _ = listener.accept()
        except OSError:
            return
        with client:
            client.settimeout(2)
            try:
                with client.makefile("rb") as stream:
                    raw = stream.read(65537)
                if len(raw) > 65536:
                    raise ValueError("oversized link")
                follow(raw, routes, runtime)
                client.sendall(b"\1")
            except (OSError, ValueError, TypeError, RecursionError):
                try:
                    client.sendall(b"\0")
                except OSError:
                    pass


def launch(arguments: list[str]) -> int:
    if arguments[:1] == ["--host"]:
        # Host is never a row in Agents. No login, configuration or inherited
        # current directory from the land selected in another terminal.
        os.chdir(HOME)
        os.environ["CODEX_HOME"] = str(HOME / ".local/state/codex-lands/host")
        os.execv(PACKAGE / "bin/codex", ["codex", *arguments])
    if arguments in (["--version"], ["-V"], ["login"], ["login", "status"], ["logout"]):
        os.chdir(HOME)
        os.execv(PACKAGE / "bin/codex", ["codex", *arguments])
    entries = json.loads((HOME / ".config/codex-lands/controller.json").read_bytes())
    routes = {
        row["id"]: (
            Path(row["directory"]),
            (HOME if row.get("view") == "home" else VIEWS) / row["label"],
        )
        for row in entries
        if row["address"] == "local" and re.fullmatch(r"[A-Za-z0-9_-]+", row["label"])
    }
    cwd = Path.cwd()
    if not arguments:
        for root, directory in routes.values():
            if cwd.is_relative_to(directory):
                arguments = [
                    "--land",
                    directory.name,
                    "--cd",
                    str(root / cwd.relative_to(directory)),
                ]
                break
        else:
            if cwd != VIEWS and cwd.is_relative_to(VIEWS):
                raise SystemExit("No land owns this directory.")
    runtime = Path("/run/user") / str(os.getuid())
    with (
        tempfile.TemporaryDirectory(prefix="codex-ui-", dir=runtime) as scratch,
        socket.socket(socket.AF_UNIX) as listener,
    ):
        listener.bind(str(Path(scratch) / "open"))
        listener.listen(8)
        threading.Thread(
            target=serve, args=(listener, routes, runtime), daemon=True
        ).start()
        with subprocess.Popen(
            [PACKAGE / "libexec/enter", "controller", *arguments],
            cwd=HOME,
            env=os.environ | {"LAND_DESKTOP": scratch},
        ) as child:
            try:
                return child.wait()
            except KeyboardInterrupt:
                return child.wait()


if __name__ == "__main__":
    raise SystemExit(launch(sys.argv[1:]))
