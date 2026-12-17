#!/usr/bin/python3 -ISB
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""First installation only. Never imports the package or sets a password."""

import hashlib
import json
import os
import pty
import pwd
import re
import select
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

DESTINATION = Path("/usr/local/libexec/codex-enclave")
PROMPT = Path("/var/lib/codex-enclave/prompt.md")
EXECUTABLE = {"window.py", "login.py", "codex", "llama-server"}
PRIVATE = {"volumes.json", "login.py", "session.py", "inference.py", "screen.py"}
FILES = (
    EXECUTABLE
    | PRIVATE
    | {
        "settings.py",
        "settings.json",
        "chat.jinja",
        "terminal.toml",
    }
)


def copy_verified(source: Path, destination: Path, expected: str) -> str:
    """Verify the copies in administrator custody, not the mutable inputs."""
    with (source / "manifest.json").open("rb") as data:
        manifest = data.read(4096)
    if hashlib.sha256(manifest).hexdigest() != expected:
        raise ValueError("Unexpected package manifest")
    content = json.loads(manifest)
    if set(content) != FILES:
        raise ValueError("Unexpected package members")
    for name in sorted(FILES):
        target = destination / name
        fd = os.open(source / name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as src, target.open("xb") as out:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("Expected a regular file")
            shutil.copyfileobj(src, out)
        with target.open("rb") as check:
            if hashlib.file_digest(check, "sha256").hexdigest() != content[name]:
                raise ValueError(f"Changed file: {name}")
        target.chmod(0o555 if name in EXECUTABLE else 0o444)
    (destination / "manifest.json").write_bytes(manifest)
    account = json.loads((destination / "settings.json").read_bytes())["account"]
    if not re.fullmatch(r"[a-z][a-z0-9_-]{1,30}", account):
        raise ValueError("Invalid account name")
    return account


def seed_prompt(path: Path, uid: int, gid: int) -> None:
    # Give the login the directory only after creating the file as administrator.
    path.parent.mkdir(mode=0o700)
    with path.open("xb") as output:
        output.write(b"You are an offline assistant. You have no tools or web access.")
        os.fchmod(output.fileno(), 0o600)
        os.fchown(output.fileno(), uid, gid)
    os.chown(path.parent, uid, gid)


def check_login(account: str) -> None:
    """An empty terminal, before password enrollment. Do not send any input."""
    pid, master = pty.fork()
    if not pid:
        try:
            os.chdir("/")
            termios.tcsetwinsize(0, (34, 116))
            os.execve(
                "/usr/bin/su",
                ["su", "--login", "--pty", account],
                {"PATH": "/usr/bin", "LANG": "C.UTF-8", "TERM": "xterm-256color"},
            )
        finally:
            os._exit(125)
    try:
        deadline = time.monotonic() + 210
        display = bytearray()
        while (left := deadline - time.monotonic()) > 0 and len(display) < 1 << 20:
            if not select.select([master], [], [], left)[0]:
                break
            try:
                block = os.read(master, 16384)
            except OSError:
                break
            if not block:
                break
            display.extend(block)
            if b"offline-disposable" in display and b"OpenAI Codex" in display:
                return
        stage = "local authentication or account setup"
        if b"Disposable offline chat." in display:
            stage = "mounts or namespace setup"
        if b"Loading the local model" in display:
            stage = "worker startup"
        if b"OpenAI Codex" in display:
            stage = "client startup"
        sys.exit(f"Blank login stopped during {stage}. Keep the account locked.")
    finally:
        os.close(master)
        with os.fdopen(os.pidfd_open(pid), "rb", buffering=0) as exited:
            if not select.select([exited], [], [], 10)[0]:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
                sys.exit(
                    "Login did not close on terminal loss. Keep the account locked."
                )
        os.waitpid(pid, 0)


def main() -> None:
    if len(sys.argv) != 3 or os.getuid() != 0 or not sys.flags.isolated:
        sys.exit("Administrator: python3 -ISB provision.py BUNDLE MANIFEST_SHA256")
    os.umask(0o077)
    root = DESTINATION
    shell = root / "login.py"
    if root.exists() or root.is_symlink() or root.parent.resolve() != root.parent:
        sys.exit("Refusing to replace an installation or follow a symlink")
    for parent in root.parents:
        info = parent.stat()
        if info.st_uid or info.st_mode & 0o022:
            sys.exit("Expected administrator-controlled installation directory")
    if PROMPT.parent.exists() or PROMPT.parent.is_symlink():
        sys.exit("Refusing to reuse an existing prompt directory")
    if str(shell) in Path("/etc/shells").read_text().split():
        sys.exit("The restricted program must not be listed as a normal shell")
    with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
        stage = Path(tmp) / "package"
        stage.mkdir()
        account = copy_verified(Path(sys.argv[1]), stage, sys.argv[2])
        try:
            pwd.getpwnam(account)
        except KeyError:
            pass
        else:
            sys.exit("Refusing to reuse a login")
        stage.rename(root)
    # useradd creates a locked account. No general shell or writable home.
    subprocess.run(
        [
            "/usr/bin/useradd",
            "--system",
            "--add-subids-for-system",
            "--user-group",
            "--no-create-home",
            "--home-dir",
            str(root),
            "--shell",
            str(shell),
            account,
        ],
        check=True,
        cwd="/",
        env={"PATH": "/usr/bin"},
    )
    entry = pwd.getpwnam(account)
    if not entry.pw_uid or not entry.pw_gid or entry.pw_shell != str(shell):
        sys.exit("Unexpected login record. Leave the account locked.")
    for file in ("/etc/subuid", "/etc/subgid"):
        if not any(
            row.startswith(account + ":") and int(row.split(":")[2]) >= 1004
            for row in Path(file).read_text().splitlines()
        ):
            sys.exit("Missing subordinate ID range. Leave the account locked.")
    for name in PRIVATE:
        path = root / name
        os.chown(path, 0, entry.pw_gid)
        path.chmod(0o550 if name in EXECUTABLE else 0o440)
    seed_prompt(PROMPT, entry.pw_uid, entry.pw_gid)
    root.chmod(0o755)
    check_login(account)
    print(f"Installed {root}. Empty login passed. The {account} password is not set.")


if __name__ == "__main__":
    main()
