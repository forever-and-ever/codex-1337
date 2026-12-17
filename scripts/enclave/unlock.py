#!/usr/bin/python3 -ISB
"""The only privileged login operation. No caller-selected operands."""

import fcntl
import os
import pwd
import resource
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
STORE = Path("/var/lib/codex-vault")
NAME = "codex-vault"
ENV = {"PATH": "/usr/bin", "LANG": "C.UTF-8", "TERM": "xterm-256color"}


def run(*args: str | Path) -> None:
    subprocess.run(args, check=True, env=ENV, cwd="/")


def namespace() -> None:
    os.unshare(os.CLONE_NEWNS)
    run("/usr/bin/mount", "-n", "--make-rprivate", "/")


def mount(store: Path, name: str, *, initialize: bool = False) -> None:
    """Leave only kernel-owned lifetimes once the mount exists."""
    image = store / "volume.luks"
    info = image.lstat()
    if info.st_uid or info.st_nlink != 1 or info.st_mode != stat.S_IFREG | 0o600:
        raise ValueError("Unexpected vault file")
    target = store / "mnt"
    device = Path("/dev/mapper") / name
    if device.is_symlink() or device.exists():
        raise BlockingIOError
    # A terminal loss must not interrupt the short open-to-defer handoff.
    # cryptsetup owns the terminal, including no-echo passphrase input.
    previous = signal.pthread_sigmask(
        signal.SIG_BLOCK, {signal.SIGHUP, signal.SIGTERM, signal.SIGINT}
    )
    try:
        run(
            "/usr/bin/cryptsetup",
            "open",
            "--type",
            "luks2",
            "--disable-keyring",
            "--tries",
            "1",
            "--timeout",
            "120",
            image,
            name,
        )
        try:
            if initialize:
                run("/usr/bin/mkfs.ext4", "-q", "-m", "0", "-E", "nodiscard", device)
            run(
                "/usr/bin/mount",
                "-ni",
                "-t",
                "ext4",
                "-o",
                "nodev,nosuid,noexec",
                device,
                target,
            )
        finally:
            run("/usr/bin/cryptsetup", "close", "--deferred", name)
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, previous)


def subordinate(kind: str, entry: pwd.struct_passwd) -> int:
    rows = [
        row.split(":")
        for row in Path("/etc/sub" + kind).read_text().splitlines()
        if row.startswith((entry.pw_name + ":", str(entry.pw_uid) + ":"))
    ]
    if len(rows) != 1 or int(rows[0][2]) < 1004 or int(rows[0][1]) < 1:
        raise ValueError("Expected one subordinate ID range")
    # unshare --map-root-user --map-auto reserves inner 0 for the login.
    return int(rows[0][1]) - 1


def views(store: Path, entry: pwd.struct_passwd) -> None:
    """On disk the desktop owner has ordinary files. Map just one UID per view."""
    user = subordinate("uid", entry)
    group = subordinate("gid", entry)
    for folder, uid, gid in (
        ("prompt", entry.pw_uid, entry.pw_gid),
        ("home", user + 1000, group + 1000),
        ("work", user + 1004, group + 1004),
    ):
        source = store / "mnt" / folder
        target = store / folder
        info = source.lstat()
        if not info.st_uid or not info.st_gid or info.st_mode != stat.S_IFDIR | 0o700:
            raise ValueError("Invalid vault ownership")
        run(
            "/usr/bin/mount",
            "-n",
            "--bind",
            "--map-users",
            f"{info.st_uid}:{uid}:1",
            "--map-groups",
            f"{info.st_gid}:{gid}:1",
            source,
            target,
        )
        mapped = target.lstat()
        if (mapped.st_uid, mapped.st_gid) != (uid, gid):
            raise ValueError("Incorrect vault ID mapping")


def launch(entry: pwd.struct_passwd) -> None:
    import login

    os.setgroups([])
    os.setresgid(entry.pw_gid, entry.pw_gid, entry.pw_gid)
    os.setresuid(entry.pw_uid, entry.pw_uid, entry.pw_uid)
    prompt = login.open_prompt(STORE / "prompt/prompt.md")
    args = login.enclosure(
        ROOT, login.volumes(ROOT), prompt, STORE / "home", STORE / "work"
    )
    os.execve(args[0], args, ENV)


def main() -> None:
    if len(sys.argv) != 1 or os.getuid() or os.geteuid() or not sys.flags.isolated:
        sys.exit("Use codex --enclave.")
    os.umask(0o077)
    os.chdir("/")
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    sys.path.insert(0, str(ROOT))
    from settings import Settings

    entry = pwd.getpwnam(Settings.load(ROOT).account)
    if (
        not entry.pw_uid
        or not entry.pw_gid
        or os.environ.get("SUDO_UID") != str(entry.pw_uid)
        or entry.pw_shell != str(ROOT / "login.py")
        or not all(os.isatty(fd) for fd in range(3))
        or len({os.ttyname(fd) for fd in range(3)}) != 1
        or os.tcgetpgrp(0) != os.getpgrp()
    ):
        sys.exit("Expected a private login terminal.")
    os.environ.clear()
    lock = os.open(STORE, os.O_DIRECTORY | os.O_NOFOLLOW)
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    namespace()
    mount(STORE, NAME)
    views(STORE, entry)
    launch(entry)


if __name__ == "__main__":
    try:
        main()
    except BlockingIOError:
        sys.exit("Close the open vault first.")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError):
        print("Could not open the offline workspace.", flush=True)
        time.sleep(2)
        sys.exit(1)
