#!/usr/bin/python3 -ISB
"""Administrator-only maintenance. This program is never a login shell."""

import fcntl
import os
import pwd
import re
import resource
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release
import unlock
from provision import verify_existing
from settings import Settings

LIVE = Path("/usr/local/libexec/codex-enclave")
PENDING = LIVE.with_suffix(".pending")
PREVIOUS = LIVE.with_suffix(".previous")


def sync(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def check_host(entry: pwd.struct_passwd) -> None:
    if (
        not entry.pw_uid
        or not entry.pw_gid
        or entry.pw_shell != str(LIVE / "login.py")
        or entry.pw_shell in Path("/etc/shells").read_text().split()
    ):
        raise ValueError("Check the restricted login shell")
    unlock.subordinate("uid", entry)
    unlock.subordinate("gid", entry)
    # Only attest the local PAM shape we support; includes require manual review.
    auth = [
        line.split("#", 1)[0].split()
        for line in Path("/etc/pam.d/su-l").read_text().splitlines()
    ]
    if [row for row in auth if row and row[0] == "auth"] != [
        ["auth", "sufficient", "pam_rootok.so"],
        ["auth", "required", "pam_unix.so"],
    ]:
        raise ValueError("Review the login PAM policy")
    sshd = Path("/usr/bin/sshd")
    if sshd.exists():
        policy = subprocess.check_output([sshd, "-T"], env=unlock.ENV, text=True)
        allowed = [
            user
            for line in policy.splitlines()
            if line.lower().startswith("allowusers ")
            for user in line.split()[1:]
        ]
        denied = [
            user
            for line in policy.splitlines()
            if line.lower().startswith("denyusers ")
            for user in line.split()[1:]
        ]
        if entry.pw_name not in denied and (
            not allowed
            or entry.pw_name in allowed
            or any(not re.fullmatch(r"[\w.-]+", user) for user in allowed)
        ):
            raise ValueError("Verify that SSH excludes the offline account")


def check_publisher(root: Path, entry: pwd.struct_passwd) -> None:
    snapshot = release.verify(root, entry)
    if snapshot is None:
        print("Client updates: administrator only")
        return
    try:
        label = os.pread(snapshot.distribution, 512, 0).decode("ascii")
        print(f"Signed client and reader: tui-{release.revision(label)}")
    finally:
        snapshot.close()


def status(store: Path, entry: pwd.struct_passwd) -> None:
    marker = store / "layout"
    print(
        "Storage:",
        "split"
        if marker.is_file() and marker.read_bytes() == unlock.LAYOUT
        else "migration required",
    )
    for root in (LIVE, PENDING):
        if not os.path.lexists(root):
            continue
        digest = release.digest(root / "manifest.json")
        verify_existing(root, digest)
        print(f"{root.name}: {digest}")
        try:
            check_publisher(root, entry)
        except release.UpdateRequired:
            print(
                "Installed pair: update the administrator package to follow local builds."
            )
        except (subprocess.SubprocessError, ValueError, OSError):
            print("Installed pair: check the signed local release.")


def switch(
    live: Path, other: Path, store: Path, current: str, incoming: str, *, rollback: bool
) -> None:
    # Caller holds the stable store lock. Also cover pre-lock installations.
    with (live / "session.py").open("rb") as old:
        fcntl.flock(old, fcntl.LOCK_EX | fcntl.LOCK_NB)
        parent = live.parent
        previous = live.with_suffix(".previous")
        # A crash after exchange leaves the old release at .pending.
        installed = release.digest(live / "manifest.json")
        resumed = not rollback and current != incoming and installed == incoming
        verify_existing(live, incoming if resumed else current)
        verify_existing(other, current if resumed else incoming)
        if Settings.load(live).account != Settings.load(other).account:
            raise ValueError("Account changes require separate provisioning")
        target = live if resumed else other
        if not (resumed or rollback):
            check_publisher(target, pwd.getpwnam(Settings.load(target).account))
        marker = store / "layout"
        if marker.exists():
            if (
                marker.read_bytes() != unlock.LAYOUT
                or not (target / "layout").is_file()
                or (target / "layout").read_bytes() != unlock.LAYOUT
            ):
                raise ValueError("Incompatible vault layout")
        elif not rollback and (target / "layout").read_bytes() != unlock.LAYOUT:
            raise ValueError("No migration for this layout")
        for path in other.iterdir():
            sync(path)
        sync(other)
        if not resumed:
            unlock.run("/usr/bin/mv", "--exchange", "--no-copy", "-T", other, live)
            sync(parent)
        if not rollback:
            with tempfile.TemporaryDirectory(dir=parent) as tmp:
                if previous.exists():
                    verify_existing(
                        previous, release.digest(previous / "manifest.json")
                    )
                    previous.rename(Path(tmp) / "retired")
                other.rename(previous)
                sync(parent)
        print(f"Installed {incoming}\nPrevious {current}")


def snapshot(root: Path) -> bytes:
    owner = unlock.require_private(root / "prompt")
    fd = os.open(root / "prompt/prompt.md", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as src:
        st = os.fstat(fd)
        if (
            st.st_mode != stat.S_IFREG | 0o600
            or st.st_uid != owner.st_uid
            or st.st_nlink != 1
            or not 0 < st.st_size <= 65536
        ):
            raise ValueError("Check prompt ownership and size")
        data = src.read(65537)
        if len(data) != st.st_size or not data.decode().strip() or b"\0" in data:
            raise ValueError("Invalid private prompt")
        return data


def split(store: Path, entry: pwd.struct_passwd) -> None:
    """Create only new storage. An interrupted split resumes from the reserved image."""
    root = store / "mnt"
    before = snapshot(root)
    owner = unlock.require_private(root / "home")
    image = root / unlock.IMAGE
    target = root / "work"
    marker = store / "layout"
    reserve = root / ".work-reservation"
    if not marker.exists():
        if shutil.disk_usage(root).free < unlock.WORK_SIZE + (64 << 20):
            raise ValueError("Free space in the closed-session vault before migration")
        if (
            os.path.lexists(image)
            or os.path.lexists(root / "previous-work")
            or os.path.lexists(reserve)
        ):
            raise ValueError("Unexpected storage before migration")
        unlock.require_private(target)
        # From here on only split-aware packages may run. An empty marker
        # means resume the migration, never start a session.
        marker.touch(mode=0o600, exist_ok=False)
        sync(store)
    if marker.read_bytes() not in (b"", unlock.LAYOUT):
        raise ValueError("Unknown storage layout")
    if not image.exists():
        if marker.read_bytes():
            raise ValueError("Workspace storage missing")
        # Only this private, fixed reservation may be discarded after a crash.
        if reserve.exists():
            info = reserve.lstat()
            if (
                info.st_uid
                or info.st_mode != stat.S_IFREG | 0o600
                or info.st_nlink != 1
            ):
                raise ValueError("Unexpected reservation")
            reserve.unlink()
        with reserve.open("xb") as out:
            os.fchmod(out.fileno(), 0o600)
            os.posix_fallocate(out.fileno(), 0, unlock.WORK_SIZE)
        unlock.run(
            "/usr/bin/mkfs.ext4", "-q", "-F", "-m", "0", "-E", "nodiscard", reserve
        )
        # Formatting a regular file can punch holes even with nodiscard.
        # Restore the full reservation before publishing it or moving any files.
        with reserve.open("r+b") as out:
            os.posix_fallocate(out.fileno(), 0, unlock.WORK_SIZE)
            os.fsync(out.fileno())
            if os.fstat(out.fileno()).st_blocks * 512 < unlock.WORK_SIZE:
                raise ValueError("Incomplete workspace reservation")
        reserve.rename(image)
        sync(root)
    if not marker.read_bytes() and not (root / "previous-work").exists():
        unlock.require_private(target)
        target.rename(root / "previous-work")
        sync(root)
    if not marker.read_bytes() and not target.exists():
        target.mkdir(0)
        sync(root)
    unlock.attach_work(root)
    if not marker.read_bytes():
        os.chown(target, owner.st_uid, owner.st_gid)
        target.chmod(0o700)
        sync(target)
    if snapshot(root) != before:
        raise ValueError("Prompt verification failed")
    unlock.views(store, entry)
    for name in ("work", "home", "prompt"):
        unlock.run("/usr/bin/umount", "-n", store / name)
    unlock.run("/usr/bin/umount", "-n", target)
    if snapshot(root) != before:
        raise ValueError("Prompt verification failed")
    temp = store / "layout.new"
    temp.write_bytes(unlock.LAYOUT)
    sync(temp)
    temp.replace(marker)
    sync(store)


def close(store: Path) -> None:
    root = store / "mnt"
    if (
        not root.is_mount()
        or root.stat().st_dev != (Path("/dev/mapper") / unlock.NAME).stat().st_rdev
    ):
        raise ValueError("Expected an external vault mount")
    if (root / "work").is_mount():
        unlock.run("/usr/bin/umount", "-n", root / "work")
    unlock.run("/usr/bin/umount", "-n", root)


def main() -> None:
    if os.getuid() or os.geteuid() or not sys.flags.isolated:
        sys.exit("Run the installed administrator program with sudo.")
    os.chdir("/")
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.environ.clear()
    command, *args = sys.argv[1:] or [""]
    root = (
        PENDING
        if command == "update"
        or (command == "status" and Path(__file__).resolve().parent == PENDING)
        else LIVE
    )
    if (
        command == "update"
        and len(args) == 2
        and Path(__file__).resolve() == LIVE / "admin.py"
        and release.digest(LIVE / "manifest.json") == args[1]
    ):
        root = LIVE
    if Path(__file__).resolve() != root / "admin.py":
        sys.exit("Run the installed program from its expected location.")
    store = unlock.STORE
    lock = unlock.exclusive(store, unlock.NAME, closing=command == "unmount")
    try:
        if command == "unmount" and not args:
            close(store)
        else:
            entry = pwd.getpwnam(Settings.load(root).account)
            check_host(entry)
            if command == "status" and not args:
                status(store, entry)
                return
            if command in ("update", "rollback") and len(args) == 2:
                switch(
                    LIVE,
                    PENDING if command == "update" else PREVIOUS,
                    store,
                    *args,
                    rollback=command == "rollback",
                )
                return
            if args or command not in ("mount", "migrate"):
                sys.exit(
                    "Expected status, update or rollback with both digests, migrate, mount or unmount."
                )
            if command == "migrate":
                unlock.namespace()
            unlock.mount(store, unlock.NAME)
            try:
                if command == "mount":
                    if (store / "layout").read_bytes() != unlock.LAYOUT:
                        raise ValueError("Migrate the vault first")
                    unlock.attach_work(store / "mnt")
                    print(store / "mnt")
                    return
                split(store, entry)
            except BaseException:
                if command == "mount":
                    close(store)
                raise
            unlock.run("/usr/bin/umount", "-n", store / "mnt")
        for _ in range(100):
            if not os.path.lexists(Path("/dev/mapper") / unlock.NAME):
                print("Vault closed.")
                return
            time.sleep(0.05)
        sys.exit("Vault mapping still present. Check for an open mount.")
    finally:
        os.close(lock)


if __name__ == "__main__":
    main()
