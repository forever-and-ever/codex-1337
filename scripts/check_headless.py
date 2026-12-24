"""Exercise both Unix socket namespaces before selecting a managed release."""

import os
import socket
import subprocess
import sys
import tempfile
from pathlib import Path


def probe(path: str, abstract: str) -> None:
    if "DISPLAY" in os.environ or "XAUTHORITY" in os.environ:
        raise RuntimeError("display settings survived headless launch")
    for address in (path, bytes.fromhex(abstract)):
        with socket.socket(socket.AF_UNIX) as peer:
            try:
                peer.connect(address)
            except (FileNotFoundError, PermissionError):
                continue
            raise RuntimeError("external desktop socket still reachable")
    with (
        socket.socket(socket.AF_UNIX) as private,
        socket.socket(socket.AF_UNIX) as peer,
    ):
        private.bind(b"")
        private.listen()
        peer.connect(private.getsockname())


def check(launcher: str) -> None:
    with (
        tempfile.TemporaryDirectory(dir="/tmp") as scratch,
        socket.socket(socket.AF_UNIX) as filesystem,
        socket.socket(socket.AF_UNIX) as abstract,
        Path(__file__).open("rb") as program,
    ):
        path = str(Path(scratch) / "display")
        filesystem.bind(path)
        filesystem.listen()
        abstract.bind(b"")
        abstract.listen()
        # The source checkout itself may live in the private /tmp's shadow.
        subprocess.run(
            [
                launcher,
                "/usr/bin/python3",
                "-ISB",
                "-",
                path,
                abstract.getsockname().hex(),
            ],
            env=os.environ | {"DISPLAY": ":probe", "XAUTHORITY": path},
            stdin=program,
            check=True,
            timeout=20,
        )


if __name__ == "__main__":
    if sys.argv[0] == "-":
        probe(sys.argv[1], sys.argv[2])
    else:
        check(sys.argv[1])
