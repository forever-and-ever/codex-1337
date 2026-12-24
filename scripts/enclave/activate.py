#!/usr/bin/python3 -ISB
"""Operator-only creation. Never opens or formats an existing vault."""

import fcntl
import os
import pwd
import resource
import stat
import sys
import tempfile
from pathlib import Path

LIVE = Path("/usr/local/libexec/codex-enclave")
PENDING = LIVE.with_suffix(".pending")
LEGACY = Path("/var/lib/codex-enclave/prompt.md")
SUDOERS = Path("/etc/sudoers.d/codex-vault")
SIZE = 16 << 30


def prompt(entry: pwd.struct_passwd, upgrade: bool) -> bytes:
    if not upgrade:
        return b"You are an offline assistant."
    folder = LEGACY.parent.lstat()
    if folder.st_uid != entry.pw_uid or folder.st_mode != stat.S_IFDIR | 0o700:
        raise ValueError("Unexpected prompt directory")
    fd = os.open(LEGACY, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(fd)
        if (
            info.st_uid != entry.pw_uid
            or info.st_nlink != 1
            or info.st_mode != stat.S_IFREG | 0o600
            or info.st_size > 65536
        ):
            raise ValueError("Check the existing private prompt file")
        data = source.read(65537)
        if len(data) != info.st_size or b"\0" in data or not data.decode().strip():
            raise ValueError("Check the existing private prompt text")
        return data


def initialize(store: Path, owner: pwd.struct_passwd, text: bytes) -> None:
    import unlock

    for directory in ("mnt", "home", "work", "prompt"):
        (store / directory).mkdir(0o700)
    image = store / "volume.luks"
    with image.open("xb") as out:
        os.posix_fallocate(out.fileno(), 0, SIZE)
    print(
        "Choose a new vault passphrase. You will need it again to open the vault.",
        flush=True,
    )
    unlock.run(
        "/usr/bin/cryptsetup",
        "luksFormat",
        "--type",
        "luks2",
        "--verify-passphrase",
        image,
    )
    unlock.mount(store, unlock.NAME, initialize=True)
    mounted = store / "mnt"
    for name in ("home", "work", "prompt"):
        folder = mounted / name
        folder.mkdir(0o700)
        os.chown(folder, owner.pw_uid, owner.pw_gid)
    path = mounted / "prompt/prompt.md"
    with path.open("xb") as out:
        os.fchown(out.fileno(), owner.pw_uid, owner.pw_gid)
        out.write(text)
        out.flush()
        os.fsync(out.fileno())
    if path.read_bytes() != text:
        raise ValueError("Could not verify the private prompt")


def main() -> None:
    if (
        len(sys.argv) != 1
        or os.getuid()
        or os.geteuid()
        or not sys.flags.isolated
        or Path(__file__).resolve() != PENDING / "activate.py"
        or not os.isatty(0)
    ):
        sys.exit("Run the installed setup in a local terminal using sudo.")
    os.umask(0o077)
    os.chdir("/")
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    owner = pwd.getpwuid(int(os.environ["SUDO_UID"]))
    os.environ.clear()
    sys.path.insert(0, str(PENDING))
    import admin
    import unlock
    from settings import Settings

    entry = pwd.getpwnam(Settings.load(PENDING).account)
    if (
        not owner.pw_uid
        or not owner.pw_gid
        or owner.pw_uid == entry.pw_uid
        or entry.pw_shell != str(LIVE / "login.py")
    ):
        sys.exit("Expected a separate desktop user and offline login")
    admin.check_host(entry)
    admin.check_publisher(PENDING, entry)
    lock = os.open(PENDING, os.O_DIRECTORY)
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    if os.path.lexists(unlock.STORE) or os.path.lexists(SUDOERS):
        sys.exit("Refusing to replace an existing vault or login rule")
    upgrade = LIVE.is_dir()
    if upgrade:
        old = os.open(LIVE / "session.py", os.O_RDONLY)
        fcntl.flock(old, fcntl.LOCK_EX | fcntl.LOCK_NB)
    text = prompt(entry, upgrade)
    unlock.namespace()
    with (
        tempfile.TemporaryDirectory(dir=SUDOERS.parent) as rules,
        tempfile.TemporaryDirectory(dir=unlock.STORE.parent) as tmp,
        tempfile.TemporaryDirectory(dir=LIVE.parent) as retired,
    ):
        rule = Path(rules) / "login"
        rule.write_text(f'{entry.pw_name} ALL=(root) NOPASSWD: {LIVE}/unlock.py ""\n')
        rule.chmod(0o440)
        unlock.run("/usr/bin/visudo", "-cf", rule)
        stage = Path(tmp) / "vault"
        stage.mkdir(mode=0o700)
        initialize(stage, owner, text)
        admin.split(stage, entry)
        unlock.run("/usr/bin/umount", "-n", stage / "mnt")
        stage.chmod(0o711)
        # The vault is durable before the new login becomes reachable.
        stage.rename(unlock.STORE)
        os.link(rule, SUDOERS)
        if upgrade:
            unlock.run("/usr/bin/mv", "--exchange", "--no-copy", "-T", PENDING, LIVE)
            PENDING.rename(Path(retired) / "previous")
        else:
            PENDING.rename(LIVE)
    if upgrade:
        if prompt(entry, True) != text:
            sys.exit("The old prompt changed. Both copies were kept.")
        LEGACY.unlink()
    else:
        print(f"Set the login password: sudo passwd {entry.pw_name}")
    print("Vault ready. Run codex --enclave.")


if __name__ == "__main__":
    main()
