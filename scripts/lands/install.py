#!/usr/bin/python3 -ISB
"""Authenticate the installation socket and handle private executable copies."""

import argparse
import hashlib
import os
import pwd
import re
import socket
import stat
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

LIMIT = 512 * 1024 * 1024
NAME = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}")
HEADER = struct.Struct("!64sQ")
PRODUCTS = Path.home() / ".local/libexec/land-products"
BRIDGE = Path.home() / ".codex/skills/ask-for-sudo/scripts/approval.py"


def request(source: Path, name: str) -> None:
    if not NAME.fullmatch(name):
        raise ValueError("Expected a short executable name, not a path.")
    with source.open("rb") as file, socket.socket(socket.AF_UNIX) as peer:
        info = os.fstat(file.fileno())
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= LIMIT:
            raise ValueError("Choose a regular executable up to 512 MiB.")
        peer.settimeout(180)
        peer.connect("/run/codex-land-install")
        peer.sendall(HEADER.pack(name.encode(), info.st_size))
        peer.sendfile(file, count=info.st_size)
        peer.shutdown(socket.SHUT_WR)
        if peer.recv(1) != b"\1":
            raise SystemExit("Installation not confirmed.")
    print("Installed on the desktop.")


def destination(land: str, name: str) -> Path:
    if not NAME.fullmatch(land) or not NAME.fullmatch(name):
        raise ValueError("Invalid product name.")
    directory = PRODUCTS / land
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    if directory.resolve() != directory:
        raise ValueError("Installation directory must not be a link.")
    return directory / name


def publish(land: str, name: str, upload: str, digest: str) -> None:
    """The approval binds only these bytes, origin and destination."""
    target = destination(land, name)
    path = Path(upload)
    if path.parent != target.parent or not path.name.startswith(".incoming-"):
        raise ValueError("Invalid snapshot.")
    with path.open("rb") as file:
        if hashlib.file_digest(file, "sha256").hexdigest() != digest:
            raise ValueError("Changed snapshot.")
        os.fchmod(file.fileno(), 0o700)
        os.fsync(file.fileno())
    path.replace(target)


def receive(peer: socket.socket, land: str, uid: int, deployment: list[str]) -> None:
    """The operator's socket unit supplies the land identity, not the sender."""
    _, caller, _ = struct.unpack(
        "3i", peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
    )
    if caller != uid or uid == os.getuid() or not NAME.fullmatch(land):
        raise PermissionError("Wrong peer.")
    peer.settimeout(30)
    if peer.recv(1, socket.MSG_PEEK) == b"\0":
        # The legacy header always starts with an ASCII product name.
        # Pass only operator-supplied arguments and the authenticated socket.
        if not deployment or not re.fullmatch("[0-9a-f]{24}", deployment[0]):
            raise PermissionError("Deployment needs a registered installation ID.")
        if deployment[1:] not in ([], ["--releases"]):
            raise ValueError("Unknown deployment scope.")
        peer.setblocking(True)
        os.set_inheritable(peer.fileno(), True)
        os.execv(
            "/usr/bin/python3",
            [
                "python3",
                "-ISB",
                Path(__file__).resolve().with_name("deploy.py"),
                "receive",
                f"{land} · {deployment[0]}",
                str(uid),
                *deployment[1:],
            ],
        )
    with peer.makefile("rb") as stream:
        header = stream.read(HEADER.size)
        if len(header) != HEADER.size:
            raise ValueError("Missing header.")
        raw, length = HEADER.unpack(header)
        if not 0 < length <= LIMIT:
            raise ValueError("Invalid snapshot size.")
        name = raw.rstrip(b"\0").decode("ascii")
        target = destination(land, name)
        with tempfile.NamedTemporaryFile(
            dir=target.parent, prefix=".incoming-", delete=False
        ) as file:
            upload = Path(file.name)
            try:
                hashed = hashlib.sha256()
                remaining = length
                while remaining:
                    chunk = stream.read(min(remaining, 1024 * 1024))
                    if not chunk:
                        raise ValueError("Incomplete upload.")
                    hashed.update(chunk)
                    file.write(chunk)
                    remaining -= len(chunk)
                if stream.read(1):
                    raise ValueError("Excess bytes.")
                file.flush()
                digest = hashed.hexdigest()
                operation = "Replace" if target.exists() else "Install"
                result = subprocess.run(
                    [
                        "/usr/bin/python3",
                        "-ISB",
                        BRIDGE,
                        "request",
                        "user",
                        f"{operation} {target} from {land}. SHA-256: {digest}",
                        "/usr/bin/python3",
                        "-ISB",
                        Path(__file__).resolve(),
                        "publish",
                        land,
                        name,
                        upload,
                        digest,
                    ],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    check=False,
                )
                peer.sendall(b"\1" if result.returncode == 0 else b"\0")
            finally:
                upload.unlink(missing_ok=True)


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if Path(sys.argv[0]).name == "land-install":
            parser = argparse.ArgumentParser(description="Request a desktop install.")
            parser.add_argument("file", type=Path)
            parser.add_argument("--name")
            args = parser.parse_args()
            request(args.file, args.name or args.file.name)
        else:
            match sys.argv[1:]:
                case ["serve", label, account, *flags]:
                    with socket.socket(fileno=0) as peer:
                        receive(peer, label, pwd.getpwnam(account).pw_uid, flags)
                case ["publish", origin, product, path, sha]:
                    publish(origin, product, path, sha)
                case _:
                    raise SystemExit(64)
    except (OSError, ValueError) as error:
        raise SystemExit(str(error)) from None
