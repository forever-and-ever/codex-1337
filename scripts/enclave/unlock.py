#!/usr/bin/python3 -ISB
"""The only privileged login operation. No caller-selected operands."""

import contextlib
import fcntl
import grp
import os
import pwd
import resource
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from release import Snapshot

ROOT = Path(__file__).resolve().parent
STORE = Path("/var/lib/codex-vault")
NAME = "codex-vault"
ENV = {"PATH": "/usr/bin", "LANG": "C.UTF-8", "TERM": "xterm-256color"}


def run(*args: str | Path) -> None:
    subprocess.run(args, check=True, env=ENV, cwd="/")


def namespace() -> None:
    os.unshare(os.CLONE_NEWNS)
    run("/usr/bin/mount", "-n", "--make-rprivate", "/")


def mount(store: Path, name: str, *, initialize: bool = False) -> float:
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
            unlocked = time.clock_gettime(time.CLOCK_BOOTTIME)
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
    return unlocked


def subordinate(kind: str, entry: pwd.struct_passwd) -> int:
    ranges = []
    for line in Path("/etc/sub" + kind).read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        user, begin, count = line.split(":")
        ranges.append((user, int(begin), int(begin) + int(count)))
    owned = [row for row in ranges if row[0] in (entry.pw_name, str(entry.pw_uid))]
    if len(owned) != 1:
        raise ValueError("Expected one subordinate ID range")
    name, start, end = owned[0]
    ids = (
        [p.pw_uid for p in pwd.getpwall()]
        if kind == "uid"
        else [g.gr_gid for g in grp.getgrall()] + [p.pw_gid for p in pwd.getpwall()]
    )
    if (
        start < 65536
        or end > 0xFFFFFFFF
        or end - start < 1005
        or any(start <= i < end for i in ids)
        or any(other != name and a < end and b > start for other, a, b in ranges)
    ):
        raise ValueError("Invalid or overlapping subordinate ID range")
    return start - 1


WORK_SIZE = 12 << 30
IMAGE = ".workspace.ext4"
LAYOUT = b"split-ext4-v1\n"


def require_private(path: Path) -> os.stat_result:
    info = path.lstat()
    if info.st_mode != stat.S_IFDIR | 0o700 or not info.st_uid or not info.st_gid:
        raise ValueError("Invalid vault ownership")
    return info


def attach_work(root: Path) -> None:
    image = root / IMAGE
    info = image.lstat()
    target = root / "work"
    if (
        info.st_uid
        or info.st_mode != stat.S_IFREG | 0o600
        or info.st_nlink != 1
        or info.st_size != WORK_SIZE
        or info.st_blocks * 512 < WORK_SIZE
        or target.lstat().st_mode != stat.S_IFDIR
        or target.lstat().st_uid
    ):
        raise ValueError("Expected a reserved workspace image and closed mountpoint")
    run(
        "/usr/bin/mount",
        "-ni",
        "-t",
        "ext4",
        "-o",
        "loop,nodev,nosuid,noexec,nodiscard",
        image,
        target,
    )
    if target.stat().st_dev == root.stat().st_dev:
        raise ValueError("Workspace not mounted")


def views(store: Path, entry: pwd.struct_passwd) -> None:
    """On disk the desktop owner has ordinary files. Map just one UID per view."""
    root = store / "mnt"
    if (root / "work").stat().st_dev == root.stat().st_dev:
        raise ValueError("No separate work filesystem")
    user = subordinate("uid", entry)
    group = subordinate("gid", entry)
    for folder, uid, gid in (
        ("prompt", entry.pw_uid, entry.pw_gid),
        ("home", user + 1000, group + 1000),
        ("work", user + 1004, group + 1004),
    ):
        source = store / "mnt" / folder
        target = store / folder
        info = require_private(source)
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


def launch(
    entry: pwd.struct_passwd, unlocked: float, snapshot: "Snapshot | None"
) -> None:
    import login

    os.setgroups([])
    os.setresgid(entry.pw_gid, entry.pw_gid, entry.pw_gid)
    os.setresuid(entry.pw_uid, entry.pw_uid, entry.pw_uid)
    import select
    import socket

    from settings import Settings

    settings = Settings.load(ROOT)
    web = False
    if settings.web:
        remaining = (
            unlocked
            + 60 * settings.idle_minutes
            - time.clock_gettime(time.CLOCK_BOOTTIME)
        )
        print(
            "Allow web requests for this session? Each GET needs review. [y/N] ",
            end="",
            flush=True,
        )
        if remaining <= 0 or not select.select([0], [], [], remaining)[0]:
            return
        web = os.read(0, 32).strip().lower() == b"y"
    if web:
        import acquire

        outer, inner = socket.socketpair(type=socket.SOCK_SEQPACKET)
        with outer, inner:
            acquire.launch(ROOT, settings.tor_port, outer)
            # Bubblewrap retains the standard descriptors only. PID 1 moves
            # this private channel away from stderr before starting children.
            os.dup2(inner.fileno(), 2)
    prompt = login.open_prompt(STORE / "prompt/prompt.md")
    args = login.enclosure(
        ROOT,
        login.volumes(ROOT),
        prompt,
        STORE / "home",
        STORE / "work",
        unlocked,
        web=web,
        snapshot=snapshot,
    )
    os.execve(args[0], args, ENV)


def exclusive(store: Path, name: str, *, closing: bool = False) -> int:
    lock = os.open(store, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if not closing and (
            os.path.lexists(Path("/dev/mapper") / name) or (store / "mnt").is_mount()
        ):
            raise BlockingIOError
    except BaseException:
        os.close(lock)
        raise
    return lock


def scope(uid: int, memory: int, tasks: int) -> None:
    # A transient scope preserves the controlling TTY and the host CPU fence.
    os.execve(
        "/usr/bin/systemd-run",
        [
            "systemd-run",
            "--scope",
            "--collect",
            "--quiet",
            "--slice=system.slice",
            f"--property=MemoryMax={memory}",
            "--property=MemorySwapMax=0",
            f"--property=TasksMax={tasks}",
            "--",
            str(ROOT / "unlock.py"),
            "--bounded",
        ],
        {**ENV, "SUDO_UID": str(uid)},
    )


def main() -> None:
    if (
        sys.argv[1:] not in ([], ["--bounded"])
        or os.getuid()
        or os.geteuid()
        or not sys.flags.isolated
    ):
        sys.exit("Use codex --enclave.")
    os.umask(0o077)
    os.chdir("/")
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    sys.path.insert(0, str(ROOT))
    import release
    from settings import Settings

    settings = Settings.load(ROOT)
    entry = pwd.getpwnam(settings.account)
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
    memory = settings.memory_gib << 30
    if not sys.argv[1:]:
        scope(entry.pw_uid, memory, settings.tasks)
    cg = Path("/sys/fs/cgroup") / Path(
        "/proc/self/cgroup"
    ).read_text().strip().removeprefix("0::/").lstrip("/")
    for file, ceiling in (
        ("memory.max", memory),
        ("memory.swap.max", 0),
        ("pids.max", settings.tasks),
    ):
        if int((cg / file).read_text()) > ceiling:
            raise ValueError("Missing session limits")
    # The directory lock transfers exclusion to the fixed, deferred mapper
    # at exec. No descriptor into host storage may pass to the client.
    lock = exclusive(STORE, NAME)
    with contextlib.ExitStack() as stack:
        stack.callback(os.close, lock)
        if (
            not (STORE / "layout").is_file()
            or (STORE / "layout").read_bytes() != LAYOUT
        ):
            sys.exit("Run the offline workspace migration first.")
        snapshot = release.select(ROOT, entry)
        if snapshot:
            stack.callback(snapshot.close)
        namespace()
        unlocked = mount(STORE, NAME)
        attach_work(STORE / "mnt")
        views(STORE, entry)
        launch(entry, unlocked, snapshot)


if __name__ == "__main__":
    try:
        main()
    except BlockingIOError:
        sys.exit("Close the open vault first.")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError):
        print("Could not open the offline workspace.", flush=True)
        time.sleep(2)
        sys.exit(1)
