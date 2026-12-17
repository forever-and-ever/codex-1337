#!/usr/bin/python3 -ISB
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Restricted login shell. One fresh mount, PID and network namespace per window."""

import json
import os
import pwd
import resource
import stat
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PROMPT = Path("/var/lib/codex-enclave/prompt.md")


# Linux x86-64 runtime closure. No host /etc, /proc, home, sockets or shell.
BASE = (
    "ld-linux-x86-64.so.2 libc.so.6 libgcc_s.so.1 libm.so.6 libz.so.1 "
    "libbrotlidec.so.1 libbrotlienc.so.1 libbrotlicommon.so.1 libzstd.so.1 "
)
CLIENT = BASE + "libssl.so.4 libcrypto.so.4 libbz2.so.1.0"
WORKER = BASE + "libgomp.so.1 libssl.so.4 libcrypto.so.4 libstdc++.so.6"
SUPERVISOR = (
    BASE + "libpython3.14.so.1.0 libssl.so.3 libcrypto.so.3 libexpat.so.1 "
    "libbz2.so.1.0 liblzma.so.5 libmpdec.so.4 libffi.so.8 libseccomp.so.2"
)


def fingerprint(info: os.stat_result) -> tuple[int, int, int, int]:
    if info.st_uid or info.st_mode != stat.S_IFREG | 0o444:
        raise ValueError("Expected read-only public weights")
    return info.st_dev, info.st_ino, info.st_size, info.st_ctime_ns


def volumes(root: Path) -> list[tuple[str, int]]:
    # Hash once at enrollment. Bind the verified descriptors, never reopen a name.
    handles = []
    for name, identity in json.loads((root / "volumes.json").read_bytes()):
        fd = os.open(name, os.O_PATH | os.O_NOFOLLOW)
        if list(fingerprint(os.fstat(fd))) != identity:
            raise ValueError("Model changed; review the installation")
        os.set_inheritable(fd, True)
        handles.append((Path(name).name, fd))
    if not handles:
        raise ValueError("No local model")
    return handles


def open_prompt(path: Path) -> int:
    # The directory's parent is administrator-owned. Never follow a replacement
    # name after checking the file or bind the rest of the directory.
    directory = path.parent.lstat()
    uid = os.getuid()
    if directory.st_uid != uid or directory.st_mode != stat.S_IFDIR | 0o700:
        raise ValueError("Expected a private prompt directory")
    fd = os.open(path, os.O_PATH | os.O_NOFOLLOW)
    info = os.fstat(fd)
    if info.st_uid != uid or info.st_mode != stat.S_IFREG | 0o600 or info.st_nlink != 1:
        os.close(fd)
        raise ValueError("Expected a private prompt file")
    os.set_inheritable(fd, True)
    return fd


def enclosure(root: Path, weights: list[tuple[str, int]], prompt: int) -> list[str]:
    args = [
        "/usr/bin/unshare",
        "--map-root-user",
        "--map-auto",
        "--",
        "/usr/bin/bwrap",
        "--unshare-ipc",
        "--unshare-net",
        "--unshare-pid",
        "--as-pid-1",
        "--unshare-uts",
        "--hostname",
        "offline-disposable",
        "--new-session",
        "--die-with-parent",
        "--clearenv",
        "--dev",
        "/dev",
    ]

    def bind(source: str | Path, target: str) -> None:
        args.extend(("--ro-bind", str(source), target))

    # All ancestors of a read-only mount must be traversable after the UID drop.
    for directory in (
        "/usr",
        "/usr/lib",
        "/box",
        "/box/bin",
        "/box/dev",
        "/box/home",
        "/box/proc",
        "/box/run",
        "/box/run/user",
        "/box/usr",
        "/box/usr/lib",
        "/engine",
        "/engine/dev",
        "/engine/weights",
        "/engine/usr",
        "/engine/usr/lib",
    ):
        args += ["--perms", "0755", "--dir", directory]
    for prefix, libs in (("", SUPERVISOR), ("/box", CLIENT), ("/engine", WORKER)):
        for link in ("/lib", "/lib64"):
            args.extend(("--symlink", "usr/lib", prefix + link))
        for lib in libs.split():
            bind("/usr/lib/" + lib, prefix + "/usr/lib/" + lib)
        if prefix:
            args.extend(("--dev-bind", "/dev/null", prefix + "/dev/null"))
            bind("/dev/urandom", prefix + "/dev/urandom")
    for path in ("/usr/bin/python3.14", "/usr/lib/python3.14"):
        bind(path, path)
    args += ["--perms", "0000", "--tmpfs", "/usr/lib/python3.14/site-packages"]
    for script in (
        "session.py",
        "screen.py",
        "inference.py",
        "settings.py",
        "settings.json",
    ):
        bind(root / script, "/" + script)
    for folder in (
        "/box/work",
        "/box/tmp",
        "/box/home/guest",
        "/box/run/user/1000",
        "/box/proc/self",
        "/engine/ipc",
        "/engine/tmp",
    ):
        args += ["--perms", "0755", "--dir", folder]
    args += ["--ro-bind-fd", str(prompt), "/prompt.md"]
    bind(root / "codex", "/box/bin/codex")
    # current_exe needs this link, not a mounted procfs.
    args += ["--symlink", "/bin/codex", "/box/proc/self/exe"]
    args += ["--dev-bind", "/dev/tty", "/box/dev/tty"]
    bind(root / "llama-server", "/engine/server")
    bind(root / "chat.jinja", "/engine/template")
    for name, fd in weights:
        args += ["--ro-bind-fd", str(fd), "/engine/weights/" + name]
    args += ["--chdir", "/", "--remount-ro", "/"]
    args += ["/usr/bin/python3.14", "-ISBu", "/session.py", weights[0][0]]
    return args


def main() -> None:
    sys.path.insert(0, str(ROOT))
    from settings import Settings

    os.environ.clear()
    os.chdir("/")
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    account = pwd.getpwuid(os.getuid())
    if (
        len(sys.argv) != 1
        or not account.pw_uid
        or account.pw_uid != os.geteuid()
        or account.pw_shell != str(ROOT / "login.py")
        or account.pw_name != Settings.load(ROOT).account
        or not all(os.isatty(fd) for fd in range(3))
        or len({os.ttyname(fd) for fd in range(3)}) != 1
        or os.tcgetpgrp(0) != os.getpgrp()
    ):
        sys.exit("Offline chat requires its own local login terminal.")
    print(
        "Disposable offline chat. Closing this window discards the session.", flush=True
    )
    try:
        prompt = open_prompt(PROMPT)
    except (OSError, ValueError):
        sys.exit(
            f"Check {PROMPT}: expected a private file (0600) in a private directory (0700)."
        )
    args = enclosure(ROOT, volumes(ROOT), prompt)
    os.execve(args[0], args, {"PATH": "/usr/bin", "LANG": "C.UTF-8"})


if __name__ == "__main__":
    main()
