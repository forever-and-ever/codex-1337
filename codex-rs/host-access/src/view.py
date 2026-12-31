"""Trusted Host bootstrap. Embedded in the installed binary; no project imports."""

import ctypes as c
import json
import os
import re
import stat
import struct
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path
from typing import NoReturn

libc = c.CDLL(None, use_errno=True)
EMPTY = 0x1000
BIND = 4096
RECURSIVE = 16384
PRIVATE = 1 << 18
OPEN_TREE_CLONE = 1
NOFOLLOW = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC
MOUNT_ID = 0x4000
BIRTH = 0x800
SEALS = ("shared:", "master:", "propagate_from:")
PROGRAMS = [
    "bash",
    "cat",
    "chmod",
    "cmp",
    "cp",
    "cut",
    "date",
    "diff",
    "du",
    "env",
    "find",
    "grep",
    "head",
    "ls",
    "mkdir",
    "mv",
    "printf",
    "python3",
    "readlink",
    "rg",
    "rm",
    "rmdir",
    "sed",
    "sort",
    "stat",
    "tail",
    "touch",
    "tr",
    "uniq",
    "wc",
]
LIBRARIES = [
    "libacl.so.1",
    "libattr.so.1",
    "libc.so.6",
    "libcap.so.2",
    "libgcc_s.so.1",
    "libm.so.6",
    "libncursesw.so.6",
    "libpcre2-8.so.0",
    "libreadline.so.8",
    "libz.so.1",
    "liblzma.so.5",
    "libbz2.so.1",
    "libexpat.so.1",
    "libffi.so.8",
    "libcrypto.so.3",
    "libssl.so.3",
    "libsqlite3.so.0",
]
PY = f"python{sys.version_info.major}.{sys.version_info.minor}"
STDLIB = Path("/usr/lib") / PY
LOADER = "ld-linux-x86-64.so.2"


def require(ok: bool) -> None:
    if not ok:
        raise ValueError("unrepresentable Host projection")


def checked(result: int) -> int:
    if result < 0:
        raise OSError(c.get_errno(), os.strerror(c.get_errno()))
    return result


def mount(source: str, target: Path, flags: int, kind: bytes | None = None) -> None:
    checked(
        libc.mount(
            os.fsencode(source), os.fsencode(target), kind, c.c_ulong(flags), None
        )
    )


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


def boundaries(root: Path) -> list[str]:
    names = set()
    for point, _, _ in layout():
        if point != root and point.is_relative_to(root):
            names.add(point.relative_to(root))
    return sorted(str(name) for name in names if names.isdisjoint(name.parents))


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


def inspect(path: Path, protected: list[Path], startup: list[Path]) -> dict:
    fd = open_path(path)
    try:
        tree, identity = identify(fd)
        # Match both the selected route and the underlying filesystem location
        # of a bind alias. No grant includes the controller's private roots.
        mount_id = next(
            s.split()[1]
            for s in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines()
            if s.startswith("mnt_id:")
        )
        point, _, root = next(row for row in layout() if row[1] == mount_id)
        routes = path, Path(root) / path.relative_to(point)
        for route in routes:
            require(
                route.is_absolute()
                and all(
                    not route.is_relative_to(p) and not p.is_relative_to(route)
                    for p in protected
                )
            )
        read_only = any(
            route.is_relative_to(p) or p.is_relative_to(route)
            for route in routes
            for p in startup
        )
        return {
            "path": str(path),
            "tree": tree,
            "identity": identity,
            "cuts": boundaries(path),
            "read_only": read_only,
        }
    finally:
        os.close(fd)


def preview(path: str, protected: list[Path], startup: list[Path]) -> dict | str:
    """A missing or indirect hint must not discard its valid neighbours."""
    if not path.startswith("/") or path.startswith("//") or ".." in Path(path).parts:
        return "Enter an absolute path without '..'."
    try:
        return inspect(Path(path), protected, startup)
    except FileNotFoundError:
        return "Not found. Choose another location."
    except IndirectPath:
        return "Symlink in path. Choose the real location."
    except (ValueError, OSError):
        pass
    return "Unavailable or protected. Choose another file or folder."


def seal(plan: dict) -> NoReturn:
    """Pin the approved objects before cloning the namespace. Never pass paths in argv."""
    for entry in plan["entries"]:
        binding = entry["binding"]
        path = Path(binding["path"])
        require(
            inspect(
                path,
                list(map(Path, plan["protected"])),
                list(map(Path, plan["startup"])),
            )
            == binding
        )
        require(not (entry["write"] and binding["read_only"]))
        fd = open_path(path)
        require(identify(fd) == (binding["tree"], binding["identity"]))
        os.set_inheritable(fd, True)
        entry["fd"] = fd
    source = os.memfd_create("host-projection", flags=0)
    with os.fdopen(source, "wb", closefd=False) as out:
        out.write(json.dumps(plan).encode())
    os.lseek(source, 0, os.SEEK_SET)
    os.execv(
        "/usr/bin/unshare",
        [
            "unshare",
            "--map-root-user",
            "--mount",
            "--propagation",
            "private",
            "--",
            *sys.orig_argv[:-1],
            str(source),
        ],
    )


def mask(place: Path, empty: Path) -> Path:
    """Attach to an existing object, never create a mount target in user files."""
    dest = open_path(place)
    try:
        tree, _ = identify(dest)
        cover = empty / ("dir" if tree else "file")
        clone = checked(
            libc.open_tree(-100, os.fsencode(cover), OPEN_TREE_CLONE | os.O_CLOEXEC)
        )
        try:
            checked(libc.move_mount(clone, b"", dest, b"", 0x04 | 0x40))
        finally:
            os.close(clone)
        require(os.path.samefile(cover, place))
        return cover
    finally:
        os.close(dest)


def filters() -> int:
    """No new mounts, mount metadata APIs, network, desktop IPC or process inspection."""
    sec = c.CDLL("libseccomp.so.2")
    sec.seccomp_init.restype = c.c_void_p
    ctx = c.c_void_p(sec.seccomp_init(0x7FFF0000))
    require(bool(ctx))
    fd = os.memfd_create("host-filter")
    try:
        names = [
            "mount",
            "umount2",
            "pivot_root",
            "move_mount",
            "open_tree",
            "open_tree_attr",
            "mount_setattr",
            "fsopen",
            "fsconfig",
            "fsmount",
            "fspick",
            "listmount",
            "statmount",
            "unshare",
            "setns",
            "open_by_handle_at",
            "name_to_handle_at",
            "socket",
            "socketpair",
            "ptrace",
            "pidfd_getfd",
            "process_vm_readv",
            "process_vm_writev",
            "keyctl",
            "request_key",
            "add_key",
            "io_uring_setup",
            "bpf",
            "perf_event_open",
        ]
        for name in names:
            number = sec.seccomp_syscall_resolve_name(name.encode())
            if number < 0 and name == "open_tree_attr":
                continue
            require(number >= 0)
            checked(sec.seccomp_rule_add(ctx, 0x00050001, number, 0))
        checked(sec.seccomp_export_bpf(ctx, fd))
        os.lseek(fd, 0, os.SEEK_SET)
        return fd
    finally:
        sec.seccomp_release(ctx)


def runtime() -> dict[str, str]:
    files = {f"/usr/bin/{tool}": f"/usr/bin/{tool}" for tool in PROGRAMS}
    for lib in [LOADER, *LIBRARIES, f"lib{PY}.so.1.0"]:
        files[f"/usr/lib/{lib}"] = f"/usr/lib/{lib}"
    # Keep site packages, bytecode caches and machine-specific startup customizations out.
    for path in sorted(STDLIB.iterdir()):
        if path.name in {
            "site-packages",
            "dist-packages",
            "__pycache__",
            "sitecustomize.py",
            "usercustomize.py",
        }:
            continue
        if path.is_dir() or path.suffix == ".py":
            files[str(path)] = str(path)
    return files


BOOTSTRAP = """
import json, os, sys
print('sealed', flush=True)
packet = json.loads(sys.stdin.buffer.readline())
with open('/dev/null', 'rb') as empty:
    os.dup2(empty.fileno(), 0)
try:
    match packet['action']:
        case 'exec':
            os.execv('/usr/bin/bash', ['bash', '--noprofile', '--norc', '-c', packet['command']])
        case 'read':
            with open(packet['path'], 'rb') as f:
                sys.stdout.buffer.write(f.read(65537))
        case 'save':
            with open(packet['path'], 'wb') as f:
                f.write(packet['text'].encode('utf-8'))
                f.flush()
                os.fsync(f.fileno())
        case _:
            sys.exit(125)
except (OSError, ValueError) as exc:
    print(exc)
    sys.exit(1)
"""


def prepare(plan: dict, stack: ExitStack) -> tuple[list[str], list[int], dict, dict]:
    def keep(fd: int) -> int:
        stack.callback(os.close, fd)
        return fd

    mount("none", Path("/"), RECURSIVE | PRIVATE)
    tmp = Path(plan["stage"])
    mount("tmpfs", tmp, 2 | 4 | 8, b"tmpfs")
    empty = tmp / "covers"
    empty.mkdir()
    (empty / "dir").mkdir()
    (empty / "file").touch()
    mount(str(empty), empty, BIND)
    mount("none", empty, BIND | 32 | 1 | 2 | 4 | 8)
    seccomp = keep(filters())
    args = [
        "/usr/bin/bwrap",
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--as-pid-1",
        "--cap-drop",
        "ALL",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin",
        "--setenv",
        "HOME",
        "/work",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "PYTHONDONTWRITEBYTECODE",
        "1",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--symlink",
        "bash",
        "/usr/bin/sh",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/files",
        "--seccomp",
        str(seccomp),
    ]
    descriptors = [seccomp]
    sources = runtime()
    expected = {}
    for dest, src in sources.items():
        expected[Path(dest)] = (Path(src), False)
        args.extend(["--ro-bind", src, dest])
    scratch = Path(plan["scratch"])
    require(not boundaries(scratch))
    expected[Path("/work")] = (scratch, True)
    args.extend(["--bind", str(scratch), "/work"])
    counts = {}
    for index, entry in enumerate(plan["entries"]):
        binding = entry["binding"]
        source = Path(binding["path"])
        held = keep(entry["fd"])
        require(
            os.path.samestat(os.fstat(held), source.stat())
            and boundaries(source) == binding["cuts"]
        )
        alias = entry["alias"]
        require(re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,47}", alias) is not None)
        target = Path("/files") / alias
        staged = tmp / str(index)
        if binding["tree"]:
            staged.mkdir()
        else:
            staged.touch()
        mount(str(source), staged, BIND | RECURSIVE)
        require(
            os.path.samestat(os.fstat(held), staged.stat())
            and boundaries(staged) == binding["cuts"]
        )
        # Count even the covered layers. There must be no unexplained mount in the result.
        for point, _, _ in layout():
            if point == staged or point.is_relative_to(staged):
                dest = target / point.relative_to(staged)
                counts[dest] = counts.get(dest, 0) + 1
        for name in entry["cuts"]:
            cut = Path(name)
            require(not cut.is_absolute() and ".." not in cut.parts and bool(cut.parts))
            cover = mask(staged / cut, empty)
            dest = target / cut
            expected[dest] = (cover, False)
            counts[dest] = counts.get(dest, 0) + 1
        fd = keep(open_path(staged))
        descriptors.append(fd)
        write = entry["write"]
        expected[target] = (staged, write)
        args.extend(["--bind-fd" if write else "--ro-bind-fd", str(fd), str(target)])
    return args, descriptors, expected, counts


def verify(pid: int, expected: dict, counts: dict) -> None:
    root = Path(f"/proc/{pid}/root")
    actual = {}
    for point, _, _ in layout(str(pid)):
        if str(point) in {
            "/",
            "/tmp",
            "/dev",
            "/dev/pts",
            "/dev/shm",
            "/dev/null",
            "/dev/tty",
            "/dev/urandom",
            "/dev/random",
            "/dev/full",
            "/dev/zero",
        }:
            continue
        actual[point] = actual.get(point, 0) + 1
    require(actual == {**dict.fromkeys(expected, 1), **counts})
    for target, (source, write) in expected.items():
        name = root / target.relative_to("/")
        require(os.path.samefile(source, name))
        require(write or os.statvfs(name).f_flag & os.ST_RDONLY != 0)
    require(not (root / "proc").exists())
    status = Path(f"/proc/{pid}/status").read_text().splitlines()
    values = dict(row.split(":", 1) for row in status if ":" in row)
    require(int(values["CapEff"], 16) == 0 and int(values["CapBnd"], 16) == 0)
    require(int(values["Seccomp"]) == 2 and int(values["NoNewPrivs"]) == 1)


def launch(plan: dict) -> int:
    with ExitStack() as stack:
        args, fds, expected, counts = prepare(plan, stack)
        read_end, info = os.pipe()
        stream = stack.enter_context(os.fdopen(read_end))
        args.extend(
            [
                "--info-fd",
                str(info),
                "--chdir",
                "/work",
                "--",
                "/usr/bin/python3",
                "-ISB",
                "-c",
                BOOTSTRAP,
            ]
        )
        with subprocess.Popen(
            args,
            pass_fds=(*fds, info),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        ) as proc:
            os.close(info)
            assert proc.stdout and proc.stdin
            try:
                pid = json.load(stream)["child-pid"]
                require(proc.stdout.readline(128) == b"sealed\n")
                verify(pid, expected, counts)
                print("ready", flush=True)
                packet = sys.stdin.buffer.readline(1024 * 1024)
                if not packet:
                    return 0  # An operator preflight never supplies an action.
                require(packet.endswith(b"\n"))
                proc.stdin.write(packet)
                proc.stdin.close()
                while block := proc.stdout.read(32768):
                    sys.stdout.buffer.write(block)
                return proc.wait()
            finally:
                if proc.poll() is None:
                    proc.kill()


def main() -> int:
    mode = sys.argv[1]
    if mode == "inspect":
        paths, protected, startup = json.load(sys.stdin)
        protected = list(map(Path, protected))
        startup = list(map(Path, startup))
        print(json.dumps([preview(path, protected, startup) for path in paths]))
        return 0
    if mode == "prepare":
        seal(json.loads(sys.stdin.buffer.readline()))
    with os.fdopen(int(mode)) as stream:
        return launch(json.load(stream))


sys.exit(main())
