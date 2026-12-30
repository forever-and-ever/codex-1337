#!/usr/bin/python3 -ISB
"""Propose a desktop command, a user service, or a reviewed Codex release."""

import argparse
import enum
import fcntl
import hashlib
import os
import re
import socket
import stat
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

HOME = Path.home()
BRIDGE = HOME / ".codex/skills/ask-for-sudo/scripts/approval.py"
COMMANDS = HOME / ".local/bin"
UNITS = HOME / ".config/systemd/user"
STATE = HOME / ".local/state/land-deploy"
CHANNELS = Path("/var/lib/codex-lands/channels")
PENDING = STATE / "pending"
SOURCE = Path(__file__).resolve()
ATTR = "user.land-deploy"
NAME = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}")
MAX_BINARY = 512 << 20
MAX_TEXT = 24 << 10

# Only the operator materializes the worker's executable layout.
WORKER = {
    "backend": "bin/codex-land-server",
    "codex-code-mode-host": "bin/codex-code-mode-host",
    "codex-land-server": "libexec/connected.py",
    "headless-exec": "libexec/headless-exec",
    "land-install": "libexec/install.py",
    "land-deploy": "libexec/deploy.py",
    "receive.py": "libexec/receive.py",
}
BUNDLE = frozenset(WORKER.values()) | {
    "SHA256SUMS",
    "distribution",
    "_codex",
    "bin/codex",
    "bin/codex-land",
    "bin/codex-land-grants",
    "libexec/enter",
    "libexec/desktop.py",
    "libexec/move.py",
    "libexec/codex-headless",
    "licenses/Codex-LICENSE",
    "licenses/Codex-NOTICE",
}


class Action(enum.StrEnum):
    INSTALL = "install"
    ENABLE = "enable-and-start"
    RESTART = "restart"
    PRODUCTION = "production"
    STAGING = "staging"

    @property
    def release(self) -> bool:
        return self in (Action.PRODUCTION, Action.STAGING)


class Receipt(enum.IntEnum):
    INSTALLED = 10
    ACTIVE = 11
    SERVICE_FAILED = 12
    SELECTED = 13
    CONFLICT = 14


def require(ok: bool, message: str) -> None:
    if not ok:
        raise ValueError(message)


def digest(file: Path) -> str:
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_inventory(action: Action, files: dict[str, int]) -> None:
    require(0 < sum(files.values()) <= 2 << 30, "Invalid upload size.")
    if action.release:
        require(
            files.keys() == BUNDLE | {"reviews"},
            "Expected a complete Lands release and review receipt.",
        )
    else:
        commands = services = 0
        for key in files:
            kind, _, name = key.partition("/")
            require(NAME.fullmatch(name) is not None, "Expected a name, not a path.")
            if kind == "bin":
                commands += 1
            elif kind == "unit" and name.endswith(".service"):
                services += 1
            else:
                raise ValueError("Expected a command or user service.")
        require(
            commands <= 1 and services <= 1,
            "Supply at most one command and one service.",
        )
        require(
            action is Action.INSTALL or services == 1,
            "Select a user service for this action.",
        )
    for key, size in files.items():
        limit = (
            MAX_TEXT
            if key.startswith("unit/")
            or key in ("reviews", "SHA256SUMS", "distribution")
            else MAX_BINARY
        )
        require(0 < size <= limit, f"Invalid size for {key}.")


def request() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "file", type=Path, nargs="?", help="executable or complete release directory"
    )
    parser.add_argument("--name", help="desktop command name")
    parser.add_argument("--unit", type=Path, help="systemd user .service file")
    action = parser.add_mutually_exclusive_group()
    action.add_argument(
        "--enable-now", action="store_const", dest="action", const=Action.ENABLE
    )
    action.add_argument(
        "--restart", action="store_const", dest="action", const=Action.RESTART
    )
    action.add_argument("--codex", dest="action", choices=["production", "staging"])
    parser.add_argument("--reviews", type=Path, help="Codex security review receipt")
    args = parser.parse_args()
    operation = Action(args.action or Action.INSTALL)
    files: dict[str, Path] = {}
    if operation.release:
        if not args.file or not args.reviews or args.name or args.unit:
            parser.error("--codex requires a release directory and --reviews FILE only")
        files = {key: args.file / key for key in sorted(BUNDLE)}
        files["reviews"] = args.reviews
    else:
        if (
            args.reviews
            or not (args.file or args.unit)
            or (args.name and not args.file)
        ):
            parser.error("supply an executable, --unit FILE or both")
        if args.file:
            files["bin/" + (args.name or args.file.name)] = args.file
        if args.unit:
            files["unit/" + args.unit.name] = args.unit
    sizes = {}
    for key, path in files.items():
        info = path.lstat()
        require(stat.S_ISREG(info.st_mode), "Send only regular files.")
        sizes[key] = info.st_size
    check_inventory(operation, sizes)
    header = (
        operation + "\n" + "".join(f"{name} {size}\n" for name, size in sizes.items())
    )
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(240)
        peer.connect("/run/codex-land-install")
        peer.sendall(b"\0" + header.encode("ascii") + b"\n")
        for key, path in files.items():
            with path.open("rb") as data:
                require(
                    peer.sendfile(data, count=sizes[key]) == sizes[key], "Short read."
                )
        peer.shutdown(socket.SHUT_WR)
        match int.from_bytes(peer.recv(1), "big"):
            case Receipt.INSTALLED:
                print("Installed on the desktop.")
            case Receipt.ACTIVE:
                print("Installed. User service active.")
            case Receipt.SERVICE_FAILED:
                raise SystemExit(
                    "Installed, but service activation failed. Check the unit on the desktop."
                )
            case Receipt.SELECTED:
                print("Release selected. Workers switch at idle.")
            case Receipt.CONFLICT:
                raise SystemExit(
                    "Desktop target unavailable or owned by another installation."
                )
            case _:
                raise SystemExit(
                    "Deployment not confirmed. Check the desktop before retrying."
                )


def unpack(stream: BinaryIO, folder: Path, releases: bool) -> Action:
    require(stream.read(1) == b"\0", "Wrong protocol.")
    operation = Action(stream.readline(32).removesuffix(b"\n").decode("ascii"))
    require(
        not operation.release or releases, "This land cannot propose a channel change."
    )
    sizes: dict[str, int] = {}
    while (line := stream.readline(160)) != b"\n":
        key, _, length = line.removesuffix(b"\n").decode("ascii").partition(" ")
        require(
            line.endswith(b"\n")
            and length.isdecimal()
            and key not in sizes
            and len(sizes) <= len(BUNDLE),
            "Invalid inventory.",
        )
        sizes[key] = int(length)
    check_inventory(operation, sizes)
    for key, size in sizes.items():
        path = folder / key
        path.parent.mkdir(exist_ok=True)
        with path.open("xb") as out:
            while size:
                chunk = stream.read(min(size, 1 << 20))
                require(bool(chunk), "Incomplete snapshot.")
                out.write(chunk)
                size -= len(chunk)
            out.flush()
            os.fsync(out.fileno())
    require(not stream.read(1), "Trailing upload data.")
    return operation


def manager(*args: str) -> str:
    return subprocess.check_output(
        ["/usr/bin/systemctl", "--user", "--no-pager", *args],
        text=True,
        timeout=45,
        stdin=subprocess.DEVNULL,
    ).strip()


def unit_paths() -> set[Path]:
    value = manager("show", "--property=UnitPath", "--value")
    paths = {Path(p) for p in value.split()}
    require(UNITS in paths and "\\x" not in value, "Unknown systemd user search path.")
    return paths


def no_overrides(name: str) -> None:
    # systemd inherits service.d and every dash-truncated prefix, not only NAME.d.
    overrides = {"service.d", name + ".d"}
    overrides.update(
        name[: i + 1] + ".service.d" for i, ch in enumerate(name) if ch == "-"
    )
    require(
        not any(exists(root / d) for root in unit_paths() for d in overrides),
        "Service has inherited overrides.",
    )
    require(
        not manager("show", name, "--property=DropInPaths", "--value"),
        "Service has loaded overrides.",
    )


def command_paths() -> set[Path]:
    paths = {Path(p) for p in os.get_exec_path()}
    require(all(p.is_absolute() for p in paths), "Relative command path.")
    return paths | {COMMANDS, HOME / "bin", Path("/usr/local/bin"), Path("/usr/bin")}


def exists(path: Path) -> bool:
    try:
        path.lstat()
        return True
    except FileNotFoundError:
        return False


def identity(target: Path, info: os.stat_result, checksum: str) -> bytes:
    return f":{target}:{info.st_dev}:{info.st_ino}:{info.st_mode}:{checksum}".encode()


@dataclass(frozen=True, slots=True)
class Product:
    source: Path
    target: Path
    before: str | None
    after: str
    owner: str

    def stamp(self, path: Path, checksum: str) -> bytes:
        info = path.lstat()
        require(
            stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid(),
            "Unmanaged target.",
        )
        return self.owner.encode() + identity(self.target, info, checksum)

    def verify(self, path: Path, checksum: str) -> None:
        require(
            os.getxattr(path, ATTR, follow_symlinks=False) == self.stamp(path, checksum)
            and digest(path) == checksum,
            "Not this land's unchanged installation.",
        )

    @property
    def service(self) -> bool:
        return self.target.parent == UNITS

    def describe(self) -> str:
        previous = "New" if self.before is None else f"Replaces {self.before}"
        line = f"{self.target} · {previous}\nSHA-256 {self.after}"
        if self.service:
            body = self.source.read_bytes().decode("utf-8")
            lines = body.split("\n")
            require(
                all(item.expandtabs().isprintable() for item in lines),
                "Control characters in unit.",
            )
            line += "\nRuns as your desktop user. Unit contents:\n"
            line += "\n".join("│ " + item.expandtabs() for item in lines)
        return line

    def install(self) -> None:
        self.target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        require(
            self.target.parent.resolve() == self.target.parent,
            "Linked installation directory.",
        )
        self.source.chmod(0o600 if self.service else 0o700)
        os.setxattr(self.source, ATTR, self.stamp(self.source, self.after))
        with self.source.open("rb") as data:
            os.fsync(data.fileno())
        # Take custody before checking the incumbent. No rename ever overwrites
        # a desktop path. The new hard link is also the undo record.
        slot = PENDING / self.source.parent.name
        slot.mkdir()
        proposed = slot / self.target.name
        self.source.rename(proposed)
        if self.before is not None:
            displaced = PENDING / (slot.name + ".old")
            self.target.rename(displaced)
            self.verify(displaced, self.before)
            require(displaced.lstat().st_nlink == 1, "Incumbent has other links.")
        os.link(proposed, self.target)
        self.verify(self.target, self.after)


def recover_products() -> None:
    """Roll back only our links. Keep a competing edit and its predecessor for the operator."""
    if not exists(PENDING):
        return
    for kind, base in (("unit", UNITS), ("bin", COMMANDS)):
        slot = PENDING / kind
        if not exists(slot):
            continue
        for proposed in slot.iterdir():
            target = base / proposed.name
            displaced = PENDING / (kind + ".old")
            moved = PENDING / (kind + ".withdrawn")
            installed = exists(target) and os.path.samestat(
                target.lstat(), proposed.lstat()
            )
            if installed or exists(moved):
                # An editor may have changed our inode rather than replaced it.
                stamp = os.getxattr(proposed, ATTR)
                info = proposed.lstat()
                require(
                    stamp.endswith(identity(target, info, digest(proposed))),
                    "Installation edited during publication; inspect pending.",
                )
                if installed:
                    require(not exists(moved), "Concurrent edit; inspect pending.")
                    target.rename(moved)
                require(
                    os.path.samestat(moved.lstat(), proposed.lstat()),
                    "Concurrent edit; inspect pending.",
                )
            if exists(displaced):
                if not exists(target):
                    os.link(displaced, target, follow_symlinks=False)
                require(
                    os.path.samestat(target.lstat(), displaced.lstat()),
                    "Desktop name taken; inspect pending.",
                )
            proposed.unlink()
    retire_products()


def retire_products() -> None:
    # The rename commits both products. Until then a process exit leaves
    # everything needed for recovery in the operator-only directory.
    with tempfile.TemporaryDirectory(dir=STATE) as retired:
        PENDING.rename(Path(retired) / "finished")


def inspect(source: Path, owner: str, operation: Action) -> Product:
    """Check both the slot and the namespace it would shadow."""
    service = source.parent.name == "unit"
    base = UNITS if service else COMMANDS
    target = base / source.name
    paths = unit_paths() if service else command_paths()
    require(base.resolve() == base, "Linked installation directory.")
    for path in paths:
        other = path / source.name
        require(other == target or not exists(other), "Name in use.")
    if service:
        no_overrides(source.name)
    before = None
    if exists(target):
        info = target.lstat()
        require(
            stat.S_ISREG(info.st_mode)
            and info.st_uid == os.getuid()
            and info.st_nlink == 1,
            "Unmanaged target.",
        )
        before = digest(target)
    product = Product(source, target, before, digest(source), owner)
    if before is not None:
        product.verify(target, before)
    if service:
        load = manager("show", source.name, "--property=LoadState", "--value")
        if before is None:
            require(load == "not-found", "Service name in use.")
        elif load != "not-found":
            require(
                manager("show", source.name, "--property=FragmentPath", "--value")
                == str(target),
                "Different service loaded.",
            )
        if operation is Action.ENABLE:
            require(before is None, "Enable and start requires a new service.")
            require(
                not exists(UNITS / "default.target.wants" / source.name),
                "Service already enabled.",
            )
        if operation is Action.RESTART:
            require(
                before is not None, "Restart requires a previously deployed service."
            )
    return product


@dataclass(frozen=True, slots=True)
class Products:
    action: Action
    files: tuple[Product, ...]

    def describe(self) -> str:
        return "\n\n".join(file.describe() for file in self.files)

    def apply(self) -> Receipt:
        PENDING.mkdir(mode=0o700)
        try:
            for file in self.files:
                file.install()
            for file in self.files:
                file.verify(file.target, file.after)
                if file.service:
                    no_overrides(file.target.name)
        except BaseException:
            recover_products()
            raise
        retire_products()
        if self.action is Action.INSTALL:
            return Receipt.INSTALLED
        unit = next(file.target.name for file in self.files if file.service)
        try:
            manager("daemon-reload")
            no_overrides(unit)
            require(
                manager("show", unit, "--property=FragmentPath", "--value")
                == str(UNITS / unit),
                "Different service loaded.",
            )
            for file in self.files:
                file.verify(file.target, file.after)
            if self.action is Action.ENABLE:
                # Do not follow an upload's [Install] aliases or Also= directives.
                manager("add-wants", "default.target", unit)
                manager("start", unit)
            else:
                manager("restart", unit)
            manager("is-active", unit)
        except (OSError, ValueError, subprocess.SubprocessError):
            return Receipt.SERVICE_FAILED
        return Receipt.ACTIVE


def read_selector(channel: Path, key: str) -> str | None:
    link = channel / "switch" / key
    if not exists(link):
        return None
    target = os.readlink(link)
    require(
        re.fullmatch(r"\.\./[0-9a-f]{64}", target) is not None and link.is_dir(),
        "Broken release selector.",
    )
    return target[3:]


def select(channel: Path, version: str, previous: str | None) -> None:
    switch = channel / "switch"
    with tempfile.TemporaryDirectory(dir=channel) as tmp:
        # The previous selector belongs to its successor. Until the single
        # current rename commits, the old rollback pair remains intact.
        for name, identity in [(f"before-{version}", previous), ("current", version)]:
            if identity is not None:
                link = Path(tmp) / name
                link.symlink_to("../" + identity)
                link.replace(switch / name)


def inventory(folder: Path) -> tuple[str, str]:
    checks = folder / "SHA256SUMS"
    # Neither sha256sum -c nor a general archive extractor may interpret upload paths.
    expected = "".join(
        f"{digest(folder / name)}  {name}\n" for name in sorted(BUNDLE - {"SHA256SUMS"})
    )
    require(checks.read_bytes() == expected.encode(), "Incomplete or changed bundle.")
    return digest(checks), (folder / "distribution").read_text()


@dataclass(frozen=True, slots=True)
class Release:
    channel: Path
    folder: Path
    revision: str
    before: str | None
    after: str
    reviews: str

    def describe(self) -> str:
        return (
            "Replace the desktop controller and grant publisher. Switch every worker at idle.\n"
            f"Previous: {self.before or 'none'}\nCommit: {self.revision}\n"
            f"SHA256SUMS: {self.after}\nReview references supplied by proposer:\n{self.reviews}"
        )

    def apply(self) -> Receipt:
        target = self.channel / self.after
        payload = self.folder / "libexec/releases/current"
        payload.mkdir(parents=True)
        for name, source in WORKER.items():
            os.link(self.folder / source, payload / name)
        for name in BUNDLE:
            path = self.folder / name
            path.chmod(0o555 if name.startswith(("bin/", "libexec/")) else 0o444)
        (self.folder / "reviews").unlink()
        for directory in [
            self.folder,
            *[p for p in self.folder.rglob("*") if p.is_dir()],
        ]:
            directory.chmod(0o755)
        if not exists(target):
            self.folder.rename(target)
        verify_release(target, self.after)
        require(
            read_selector(self.channel, "current") == self.before, "Channel changed."
        )
        select(self.channel, self.after, self.before)
        return Receipt.SELECTED


def verify_release(root: Path, expected: str) -> None:
    for name in BUNDLE:
        path = root / name
        mode = 0o555 if name.startswith(("bin/", "libexec/")) else 0o444
        require(
            path.resolve() == path and path.lstat().st_mode == stat.S_IFREG | mode,
            "Not an installed release file.",
        )
    require(inventory(root)[0] == expected, "Release changed.")
    for name, source in WORKER.items():
        link = root / "libexec/releases/current" / name
        require(
            link.resolve() == link and link.samefile(root / source),
            "Worker payload changed.",
        )


def inspect_release(folder: Path, action: Action) -> Release:
    channel = CHANNELS / action
    require(
        (channel / "switch").is_dir()
        and (channel / "switch").resolve() == channel / "switch",
        "Channel not provisioned.",
    )
    checksum, manifest = inventory(folder)
    require(read_selector(channel, "current") != checksum, "Release already active.")
    if exists(channel / checksum):
        verify_release(channel / checksum, checksum)
    meta = re.fullmatch(
        r"codex_version=[0-9]+\.[0-9]+\.[0-9]+\nsource_commit=([0-9a-f]{40})\n(channel=staging\n)?tui_revision=[0-9]+\n",
        manifest,
    )
    if meta is None or bool(meta[2]) != (action is Action.STAGING):
        raise ValueError("Wrong release channel or manifest.")
    # These are references for the operator to check, not proof of a review.
    reviews = (folder / "reviews").read_bytes().decode("ascii")
    identifier = r"([0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12})"
    receipt = re.fullmatch(
        f"{action} {meta[1]} {checksum}\nAstra PASS {identifier}\nDeepSeek PASS {identifier}\n",
        reviews,
    )
    require(
        receipt is not None and receipt[1] != receipt[2],
        "Missing independent review references for this build.",
    )
    return Release(
        channel, folder, meta[1], read_selector(channel, "current"), checksum, reviews
    )


def plan(folder: Path, owner: str, action: Action) -> Products | Release:
    files = {
        p.relative_to(folder).as_posix(): p.stat().st_size
        for p in folder.rglob("*")
        if p.is_file()
    }
    check_inventory(action, files)
    if action.release:
        return inspect_release(folder, action)
    return Products(
        action, tuple(inspect(folder / name, owner, action) for name in sorted(files))
    )


def review(operation: Products | Release, owner: str, action: Action) -> str:
    return f"Desktop deployment · {owner} · {action}\n{operation.describe()}"


def seal(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def receive(peer: socket.socket, owner: str, releases: bool) -> None:
    # Serialize dialogs. The approved process takes the publication lock.
    STATE.mkdir(mode=0o700, parents=True, exist_ok=True)
    require(STATE.resolve() == STATE, "Invalid staging directory.")
    peer.settimeout(30)
    with (STATE / "dialog.lock").open("a") as lock, peer.makefile("rb") as stream:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(not exists(PENDING), "Inspect pending publication on desktop.")
        with tempfile.TemporaryDirectory(dir=STATE) as staging:
            folder = Path(staging) / "snapshot"
            folder.mkdir()
            action = unpack(stream, folder, releases)
            try:
                operation = plan(folder, owner, action)
            except (OSError, ValueError, subprocess.SubprocessError):
                peer.sendall(bytes([Receipt.CONFLICT]))
                return
            text = review(operation, owner, action)
            require(len(text.encode()) <= 56 << 10, "Review exceeds dialog capacity.")
            result = subprocess.run(
                [
                    "/usr/bin/python3",
                    "-ISB",
                    BRIDGE,
                    "request-review",
                    "/usr/bin/python3",
                    "-ISB",
                    SOURCE,
                    "apply",
                    folder,
                    owner,
                    action,
                    seal(text),
                ],
                input=text.encode(),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            receipt = Path(staging) / "receipt"
            if result.returncode == 0 and receipt.exists():
                status = Receipt(int(receipt.read_text()))
                peer.sendall(bytes([status]))
            else:
                peer.sendall(b"\0")


def apply(folder: Path, owner: str, action: Action, expected: str) -> None:
    require(
        folder.parent.parent == STATE
        and folder.name == "snapshot"
        and folder.resolve() == folder,
        "Not a staged request.",
    )
    with (STATE / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        require(not exists(PENDING), "Inspect pending publication on desktop.")
        publish(folder, owner, action, expected)


def publish(folder: Path, owner: str, action: Action, expected: str) -> None:
    # Consume this name once. Approval does not follow a changed target.
    approved = folder.with_name("approved")
    folder.rename(approved)
    operation = plan(approved, owner, action)
    require(
        seal(review(operation, owner, action)) == expected,
        "Deployment changed after approval.",
    )
    receipt = operation.apply()
    (approved.parent / "receipt").write_text(str(int(receipt)))


def rollback(action: Action) -> None:
    require(action.release, "Missing channel.")
    channel = CHANNELS / action
    with (STATE / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        current = read_selector(channel, "current")
        previous = read_selector(channel, f"before-{current}") if current else None
        if not previous or not current or previous == current:
            raise ValueError("No previous release.")
        verify_release(channel / previous, previous)
        select(channel, previous, current)
    print("Previous release selected. Workers switch at idle.")


def launch(action: Action, role: str, args: list[str]) -> None:
    """Resolve one selector before opening anything in a release."""
    require(action.release, "Missing channel.")
    channel = CHANNELS / action
    version = read_selector(channel, "current")
    if not version:
        raise ValueError("No selected release.")
    root = channel / version
    match role:
        case "worker":
            os.environ["LAND_RELEASE_SWITCH"] = str(channel / "switch")
            program = root / "libexec/enter"
            args = ["managed", *args]
        case "desktop":
            program = root / "libexec/desktop.py"
        case "publisher":
            program = root / "bin/codex-land-grants"
        case _:
            raise ValueError("Unknown channel role.")
    os.execv(program, [program, *args])


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if Path(sys.argv[0]).name == "land-deploy":
            request()
        else:
            match sys.argv[1:]:
                case ["receive", label, uid, *flags] if flags in ([], ["--releases"]):
                    with socket.socket(fileno=0) as connection:
                        receive(connection, f"{label} (uid {int(uid)})", bool(flags))
                case ["apply", path, origin, method, checksum]:
                    apply(Path(path), origin, Action(method), checksum)
                case ["recover"]:
                    with (STATE / "lock").open("a") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX)
                        recover_products()
                case ["rollback", channel_name]:
                    rollback(Action(channel_name))
                case ["launch", channel_name, role_name, *args]:
                    launch(Action(channel_name), role_name, args)
                case _:
                    raise SystemExit(64)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error)) from None
