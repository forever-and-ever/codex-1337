"""Object identity and scope shared by both embedded Host helpers."""

import ctypes as c
import os
import re
import stat
import struct
import sys
from pathlib import Path

libc = c.CDLL(None, use_errno=True)
EMPTY = 0x1000
NOFOLLOW = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC
MOUNT_ID = 0x4000
BIRTH = 0x800
SEALS = ("shared:", "master:", "propagate_from:")


def require(ok: bool) -> None:
    if not ok:
        raise ValueError("unrepresentable Host projection")


def checked(result: int) -> int:
    if result < 0:
        raise OSError(c.get_errno(), os.strerror(c.get_errno()))
    return result


def unescape(field: str) -> str:
    return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m[1], 8)), field)


def layout(pid: str = "self") -> list[tuple[Path, str, str]]:
    rows = []
    for line in Path(f"/proc/{pid}/mountinfo").read_text().splitlines():
        parts = line.split()
        if pid != "self":
            require(not any(f.startswith(SEALS) for f in parts[6 : parts.index("-")]))
        rows.append((Path(unescape(parts[4])), parts[0], unescape(parts[3])))
    return rows


class IndirectPath(ValueError):
    pass


def open_path(path: Path) -> int:
    """No symlinks, including intermediate components and proc magic links."""
    require(path.is_absolute() and path.anchor == "/" and ".." not in path.parts)
    fd = os.open("/", NOFOLLOW)
    try:
        for name in path.parts[1:]:
            previous = fd
            fd = os.open(name, NOFOLLOW, dir_fd=previous)
            os.close(previous)
            if stat.S_ISLNK(os.fstat(fd).st_mode):
                raise IndirectPath
        return fd
    except BaseException:
        os.close(fd)
        raise


def identify(fd: int) -> tuple[bool, str]:
    info = os.fstat(fd)
    tree = stat.S_ISDIR(info.st_mode)
    require(tree or stat.S_ISREG(info.st_mode))
    # Linux statx: request a non-recycled mount ID and birth timestamp.
    data = c.create_string_buffer(256)
    checked(libc.statx(fd, b"", EMPTY, BIRTH | MOUNT_ID, data))
    require(struct.unpack_from("=I", data)[0] & (BIRTH | MOUNT_ID) == BIRTH | MOUNT_ID)
    birth = struct.unpack_from("=qI", data, 80)
    (mount_id,) = struct.unpack_from("=Q", data, 144)
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    return tree, f"{boot}:{mount_id}:{info.st_dev}:{info.st_ino}:{birth[0]}:{birth[1]}"


def backing(fd: int, path: Path) -> Path:
    mount_id = next(
        s.split()[1]
        for s in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines()
        if s.startswith("mnt_id:")
    )
    point, _, root = next(row for row in layout() if row[1] == mount_id)
    return Path(root) / path.relative_to(point)


class ControllerState(ValueError):
    pass


def controller_cuts(fd: int, path: Path, profile: Path) -> set[Path]:
    """The controller must not be writable through its own child view."""
    routes = [(path, profile)]
    control = open_path(profile)
    try:
        if os.fstat(fd).st_dev == os.fstat(control).st_dev:
            routes.append((backing(fd, path), backing(control, profile)))
    finally:
        os.close(control)
    cuts = set()
    for route, private in routes:
        if route.is_relative_to(private):
            raise ControllerState
        if private.is_relative_to(route):
            cuts.add(private.relative_to(route))
    return cuts


# The installed helpers are concatenated, isolated scripts. Resolve the
# ordinary module import below without consulting the project directory.
if __name__ == "__main__":
    sys.modules["objects"] = sys.modules[__name__]
