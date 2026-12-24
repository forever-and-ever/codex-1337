#!/usr/bin/python3 -ISB
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Stage a reviewed offline login. Never imports the package or handles a password."""

import hashlib
import json
import os
import pwd
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

DESTINATION = Path("/usr/local/libexec/codex-enclave")
PENDING = DESTINATION.with_suffix(".pending")
ADMIN = {"activate.py", "unlock.py", "admin.py"}
EXECUTABLE = {"window.py", "login.py", "codex", "llama-server", "codex-web-reader"}
PRIVATE = {
    "workspace.py",
    "volumes.json",
    "login.py",
    "session.py",
    "inference.py",
    "screen.py",
    "review.py",
    "acquire.py",
}
FILES = (
    EXECUTABLE
    | PRIVATE
    | ADMIN
    | {
        "layout",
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


def main() -> None:
    if len(sys.argv) not in (3, 4) or os.getuid() != 0 or not sys.flags.isolated:
        sys.exit(
            "Administrator: python3 -ISB provision.py BUNDLE MANIFEST_SHA256 [PREVIOUS_SHA256]"
        )
    os.umask(0o077)
    root = DESTINATION
    shell = root / "login.py"
    if (
        root.is_symlink()
        or root.parent.resolve() != root.parent
        or os.path.lexists(PENDING)
    ):
        sys.exit("Unexpected installation path or pending upgrade")
    for parent in root.parents:
        info = parent.stat()
        if info.st_uid or info.st_mode & 0o022:
            sys.exit("Expected administrator-controlled installation directory")
    vault = os.path.lexists("/var/lib/codex-vault")
    if vault and (not root.is_dir() or len(sys.argv) != 4):
        sys.exit("Expected an existing login and previous manifest digest")
    if str(shell) in Path("/etc/shells").read_text().split():
        sys.exit("The restricted program must not be listed as a normal shell")
    with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
        stage = Path(tmp) / "package"
        stage.mkdir()
        account = copy_verified(Path(sys.argv[1]), stage, sys.argv[2])
        try:
            entry = pwd.getpwnam(account)
        except KeyError:
            if root.exists() or os.path.lexists("/var/lib/codex-enclave"):
                sys.exit("Refusing to reuse another installation")
            # A first installation stays locked until the operator sets a password.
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
        else:
            if not root.is_dir() or entry.pw_dir != str(root):
                sys.exit("Refusing to reuse another login")
            previous = (root / "manifest.json").read_bytes()
            if (
                len(sys.argv) != 4
                or hashlib.sha256(previous).hexdigest() != sys.argv[3]
            ):
                sys.exit("Upgrade requires the previous installation manifest digest")
            for file, digest in json.loads(previous).items():
                if Path(file).name != file:
                    sys.exit("Invalid installed manifest")
                with (root / file).open("rb") as src:
                    info = os.fstat(src.fileno())
                    if (
                        info.st_uid
                        or info.st_mode & 0o022
                        or hashlib.file_digest(src, "sha256").hexdigest() != digest
                    ):
                        sys.exit("Installed files changed")
        if not entry.pw_uid or not entry.pw_gid or entry.pw_shell != str(shell):
            sys.exit("Unexpected login record")
        for name in PRIVATE:
            path = stage / name
            os.chown(path, 0, entry.pw_gid)
            path.chmod(0o550 if name in EXECUTABLE else 0o440)
        for name in ADMIN:
            (stage / name).chmod(0o500)
        stage.chmod(0o755)
        stage.rename(PENDING)
    if vault:
        print(
            f"Verified package ready: sudo {PENDING}/admin.py update {sys.argv[3]} {sys.argv[2]}"
        )
    else:
        print(f"Set up the vault locally: sudo {PENDING}/activate.py")


if __name__ == "__main__":
    main()
