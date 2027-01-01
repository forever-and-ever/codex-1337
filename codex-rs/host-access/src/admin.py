"""One authenticated batch. No shell, application code, paths or file bodies in argv."""

import fcntl
import json
import os
import stat
import sys
from contextlib import ExitStack
from pathlib import Path

from objects import (
    ControllerState,
    IndirectPath,
    controller_cuts,
    identify,
    open_path,
    require,
)

LIMIT = 64 * 1024


class TooLarge(ValueError):
    pass


def pin(stack: ExitStack, path: Path, profile: Path, *, tree: bool, write: bool) -> int:
    held = open_path(path)
    stack.callback(os.close, held)
    folder, _ = identify(held)
    require(folder == tree and not (tree and write))
    controller_cuts(held, path, profile)
    flags = os.O_CLOEXEC | os.O_NONBLOCK | os.O_NOCTTY
    flags |= os.O_RDWR if write else os.O_RDONLY
    if tree:
        flags |= os.O_DIRECTORY
    fd = os.open(f"/proc/self/fd/{held}", flags)
    stack.callback(os.close, fd)
    require(identify(fd) == identify(held))
    return fd


def listing(fd: int) -> list[dict[str, str]]:
    rows = []
    size = 0
    with os.scandir(fd) as items:
        for item in items:
            size += len(item.name.encode())
            if size > LIMIT or len(rows) >= 2048:
                raise TooLarge
            if item.is_symlink():
                kind = "link"
            elif item.is_dir(follow_symlinks=False):
                kind = "directory"
            elif item.is_file(follow_symlinks=False):
                kind = "file"
            else:
                kind = "other"
            rows.append({"name": item.name, "kind": kind})
    return sorted(rows, key=lambda row: row["name"])


def stamp(fd: int) -> str:
    info = os.fstat(fd)
    require(info.st_nlink == 1 and stat.S_ISREG(info.st_mode))
    _, identity = identify(fd)
    return f"{identity}:{info.st_uid}:{info.st_gid}:{info.st_mode}:{info.st_ctime_ns}:{info.st_mtime_ns}"


def image(fd: int, *, edit: bool) -> dict[str, str]:
    version = stamp(fd)
    info = os.fstat(fd)
    if edit:
        require(not info.st_mode & (stat.S_ISUID | stat.S_ISGID))
        require("security.capability" not in os.listxattr(fd))
        require(not os.fstatvfs(fd).f_flag & os.ST_RDONLY)
    if info.st_size > LIMIT:
        raise TooLarge
    data = os.pread(fd, LIMIT + 1, 0)
    require(info.st_size == len(data) and b"\x00" not in data and version == stamp(fd))
    return {"version": version, "text": data.decode()}


def parent_for_creation(stack: ExitStack, path: Path, profile: Path) -> int:
    require(bool(path.name))
    fd = pin(stack, path.parent, profile, tree=True, write=False)
    require(not os.fstatvfs(fd).f_flag & os.ST_RDONLY)
    try:
        os.stat(path.name, dir_fd=fd, follow_symlinks=False)
    except FileNotFoundError:
        return fd
    raise FileExistsError


def snapshot(path: Path, mode: str, expected: str | None, profile: Path) -> dict:
    try:
        with ExitStack() as stack:
            if mode == "create":
                parent = parent_for_creation(stack, path, profile)
                return {"parent": identify(parent)[1]}
            fd = pin(stack, path, profile, tree=mode == "ls", write=False)
            if expected is not None and expected != identify(fd)[1]:
                return {"error": "changed"}
            if mode == "ls":
                return {"entries": listing(fd)}
            return image(fd, edit=mode == "rw")
    except FileNotFoundError:
        return {"error": "missing"}
    except FileExistsError:
        return {"error": "exists"}
    except NotADirectoryError:
        return {"error": "not_directory"}
    except IndirectPath:
        return {"error": "symlink"}
    except ControllerState:
        return {"error": "controller"}
    except PermissionError:
        return {"error": "unreadable"}
    except TooLarge:
        return {"error": "size"}
    except (ValueError, OSError):
        return {"error": "unsupported"}


def create(stack: ExitStack, parent: int, name: str) -> int:
    flags = os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC
    fd = os.open(name, flags, 0o600, dir_fd=parent)
    stack.callback(os.close, fd)
    # Ignore setgid and default ACL inheritance for this operator-selected mode.
    os.fchown(fd, os.geteuid(), os.getegid())
    if "system.posix_acl_access" in os.listxattr(fd):
        os.removexattr(fd, "system.posix_acl_access")
    return fd


def overwrite(fd: int, data: bytes) -> None:
    remaining = memoryview(data)
    while remaining:
        n = os.pwrite(fd, remaining, len(data) - len(remaining))
        require(n > 0)
        remaining = remaining[n:]
    os.ftruncate(fd, len(data))
    os.fsync(fd)


def install(changes: dict, profile: Path) -> dict:
    # Check the whole review before the first write. The descriptors pin
    # existing files and the parent directories of new files through commit.
    with ExitStack() as stack:
        opened = {}
        for name, change in changes.items():
            path = Path(name)
            data = change["after"].encode()
            require(len(data) <= LIMIT and b"\x00" not in data)
            if "parent" in change:
                require(change["mode"] in ("0600", "0644"))
                fd = parent_for_creation(stack, path, profile)
                require(identify(fd)[1] == change["parent"])
            else:
                fd = pin(stack, path, profile, tree=False, write=True)
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                require(image(fd, edit=True) == change["before"])
            opened[path] = fd

        for path, fd in opened.items():
            change = changes[str(path)]
            if "parent" in change:
                held = parent_for_creation(stack, path, profile)
            else:
                held = open_path(path)
                stack.callback(os.close, held)
                require(stamp(fd) == change["before"]["version"])
            require(identify(held) == identify(fd))

        try:
            updated = {}
            for path, fd in opened.items():
                change = changes[str(path)]
                if "parent" in change:
                    out = create(stack, fd, path.name)
                    owner = os.geteuid(), os.getegid(), int(change["mode"], 8)
                else:
                    out = fd
                    info = os.fstat(out)
                    owner = info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)
                    require(stamp(out) == change["before"]["version"])
                overwrite(out, change["after"].encode())
                if out != fd:
                    os.fchmod(out, owner[2])
                    os.fsync(out)
                    os.fsync(fd)
                info = os.fstat(out)
                require(owner == (info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)))
                result = image(out, edit=True)
                require(result["text"] == change["after"])
                held = open_path(path)
                stack.callback(os.close, held)
                require(identify(held) == identify(out))
                updated[str(path)] = result["version"]
            return {"updated": updated}
        except (OSError, ValueError):
            return {"error": "uncertain"}


def main() -> None:
    (operation,) = sys.argv[1:]
    require(operation in ("list", "capture", "install"))
    if operation != "list":
        require(os.geteuid() == os.getegid() == 0)
    print("ready", flush=True)
    raw = sys.stdin.buffer.readline(64 * 1024 * 1024)
    require(raw.endswith(b"\n"))
    job = json.loads(raw)
    profile = Path(job["profile"])
    targets = job["targets"]
    require(0 < len(targets) <= 64)
    require(all(str(Path(name)) == name for name in targets))
    if operation == "install":
        try:
            result = install(targets, profile)
        except (ValueError, OSError):
            result = {"error": "stale"}
    else:
        allowed = ("ls",) if operation == "list" else ("ls", "r", "rw", "create")
        require(all(mode in allowed for mode, _ in targets.values()))
        result = {
            name: snapshot(Path(name), mode, expected, profile)
            for name, (mode, expected) in targets.items()
        }
    json.dump(result, sys.stdout)


main()
