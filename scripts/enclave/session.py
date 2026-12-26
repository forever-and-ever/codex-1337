"""PID 1 inside the offline enclosure. Its exit destroys the process tree."""

import contextlib
import ctypes as c
import errno
import fcntl
import http.client
import json
import os
import select
import signal
import socket
import sys
import termios
import time
import tty
from dataclasses import replace
from pathlib import Path

sys.path.insert(0, "/")
import inference
import review
import screen
import workspace
from settings import Settings

UI, MODEL, RELAY, SCREEN = 1000, 1001, 1002, 1003
HOME = Path("/box/home/guest")
LIBC = c.CDLL(None, use_errno=True)
SECCOMP = c.CDLL("libseccomp.so.2")


class Comparison(c.Structure):
    _fields_ = [
        ("index", c.c_uint),
        ("operator", c.c_int),
        ("a", c.c_uint64),
        ("b", c.c_uint64),
    ]


def limit_sockets(highest: socket.AddressFamily, *, factory: bool = False) -> None:
    # No vsock or other host transports, including via asynchronous submission.
    # The UI needs UNIX sockets and private IPv4; the worker needs only UNIX.
    if LIBC.prctl(38, 1, 0, 0, 0) or LIBC.prctl(4, 0, 0, 0, 0):
        raise OSError(c.get_errno(), "Cannot reduce privileges")
    allow, deny = 0x7FFF0000, 0x00050000 | errno.EPERM
    SECCOMP.seccomp_init.restype = c.c_void_p
    ctx = c.c_void_p(SECCOMP.seccomp_init(allow))
    if not ctx:
        raise OSError("No syscall filter")
    try:
        for name, family in (
            (b"socket", highest),
            (b"socketpair", socket.AF_UNIX),
            (b"io_uring_setup", None),
            (b"keyctl", None),
            (b"add_key", None),
            (b"request_key", None),
            (b"unshare", workspace.NAMESPACES if factory else None),
            (b"mount", None),
            (b"umount2", None),
            (b"move_mount", None),
            (b"open_tree", None),
            (b"mount_setattr", None),
            (b"pivot_root", None),
            (b"fsopen", None),
            (b"fsmount", None),
            (b"fspick", None),
            (b"chroot", None),
            (b"ptrace", None),
            (b"setns", None),
        ):
            nr = SECCOMP.seccomp_syscall_resolve_name(name)
            # Permit the factory's one exact namespace operation (NE); bound socket families (GT).
            comparison = 1 if name == b"unshare" else 6
            rule = (
                c.byref(Comparison(0, comparison, family, 0))
                if family is not None
                else None
            )
            if nr < 0 or SECCOMP.seccomp_rule_add_array(
                ctx, deny, nr, int(rule is not None), rule
            ):
                raise OSError("Cannot restrict socket families")
        if SECCOMP.seccomp_load(ctx):
            raise OSError("Cannot load syscall filter")
    finally:
        SECCOMP.seccomp_release(ctx)


def private(path: Path, uid: int) -> None:
    flags = os.ST_NOSUID | os.ST_NODEV | os.ST_NOEXEC
    options = f"size=128M,mode=0700,uid={uid},gid={uid}".encode()
    if LIBC.mount(b"tmpfs", bytes(path), b"tmpfs", flags, options):
        raise OSError(c.get_errno(), "Cannot create disposable storage")


def prepare() -> None:
    if os.getpid() != 1 or os.getuid() != 0 or Path("/proc/self").exists():
        raise RuntimeError("Not a private root")
    if socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("Unexpected network interface")
    # Route lookups only; send no packets.
    for family, address in (
        (socket.AF_INET, "192.0.2.1"),
        (socket.AF_INET6, "2001:db8::1"),
    ):
        try:
            with socket.socket(family, socket.SOCK_DGRAM) as probe:
                if probe.connect_ex((address, 443)) != errno.ENETUNREACH:
                    raise RuntimeError("Unexpected route")
        except OSError as error:
            if error.errno != errno.EAFNOSUPPORT:
                raise
    for path, uid in ((HOME, UI), (Path("/lab/work"), workspace.UID)):
        info = path.lstat()
        if info.st_uid != uid or info.st_gid != uid or info.st_mode != 0o40700:
            raise RuntimeError("Missing private vault directory")
    for path in (Path("/box/work"), Path("/box/tmp")):
        private(path, UI)
    private(Path("/lab/tmp"), workspace.UID)
    private(Path("/box/run"), 0)
    os.chmod("/box/run", 0o755)
    os.mkdir("/box/run/user", 0o755)
    os.chmod("/box/run/user", 0o755)
    os.mkdir("/box/run/user/1000", 0o700)
    os.mkdir("/box/run/user/1000/.headless-exec", 0o700)
    os.chown("/box/run/user/1000", UI, UI)
    for path in (Path("/engine/tmp"), Path("/engine/ipc")):
        private(path, MODEL)
    # Only the engine and adapter share the inference socket.
    os.chown("/engine/ipc", MODEL, RELAY)
    os.chmod("/engine/ipc", 0o2710)


def catalog_for(chat: inference.Chat) -> None:
    settings = chat.settings
    catalog = {
        "slug": settings.model,
        "base_instructions": chat.instructions,
        "display_name": settings.model,
        "description": "Offline workspace",
        "context_window": settings.context,
        "supported_reasoning_levels": [],
        "supports_reasoning_summary_parameter": False,
        "shell_type": "disabled",
        "visibility": "list",
        "priority": 0,
        "supported_in_api": True,
        "support_verbosity": False,
        "include_apps_usage_instructions": False,
        "truncation_policy": {"mode": "tokens", "limit": settings.reply},
        "experimental_supported_tools": [],
        "input_modalities": ["text"],
    }
    path = Path("/box/run/models.json")
    path.write_text(json.dumps({"models": [catalog]}))
    os.chown(path, UI, UI)
    path.chmod(0o400)


def configure(settings: Settings) -> None:
    # Only the unprivileged client, already inside its root, touches persistent state.
    folder = Path("/home/guest/.codex")
    folder.mkdir(exist_ok=True)
    path = folder / "config.toml"
    if path.exists():
        return
    with path.open("x") as config:
        config.write(f"""
model = "{settings.model}"
model_provider = "local"
model_catalog_json = "/run/models.json"
model_context_window = {settings.context}
model_auto_compact_token_limit = {settings.context - 2 * settings.reply}
compact_prompt = "Summarize the conversation for continuation. Preserve the user's requests, decisions, names, key details and unfinished work."
sandbox_mode = "read-only"
approval_policy = "never"
web_search = "disabled"
check_for_update_on_startup = false
suppress_unstable_features_warning = true
analytics.enabled = false
tui.terminal_title = []
tui.status_line = ["hostname", "model", "thread-name"]
tui.notifications = false
features.daemon_auto_start = false
features.unbounded_connection_retries = false
features.shell_snapshot = false
features.hooks = false
features.memories = false
features.plugins = false
cloud.skills.enabled = false
skills.include_instructions = false
[projects."/work"]
trust_level = "trusted"
[model_providers.local]
name = "Offline"
base_url = "http://127.0.0.1:8080/v1"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
""")


def assume(uid: int) -> None:
    os.setgroups([])
    os.setgid(uid)
    os.setuid(uid)
    limit_sockets(socket.AF_INET if uid == UI else socket.AF_UNIX)


def detach() -> None:
    devnull = os.open("/dev/null", os.O_RDWR)
    for fd in range(3):
        os.dup2(devnull, fd)
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))


def worker(settings: Settings, filename: str) -> int:
    child = os.fork()
    if child:
        return os.pidfd_open(child)
    try:
        detach()
        os.unshare(os.CLONE_NEWNET)
        os.chroot("/engine")
        os.chdir("/tmp")
        assume(MODEL)
        os.umask(0o007)
        threads = str(settings.threads)
        os.execve(
            "/server",
            [
                "server",
                "--host",
                "/ipc/model.sock",
                "--alias",
                settings.model,
                "--no-ui",
                "--no-agent",
                "--jinja",
                "--chat-template-file",
                "/template",
                "-m",
                "/weights/" + filename,
                "-c",
                str(settings.context),
                "-np",
                "1",
                "--no-context-shift",
                "--no-warmup",
                "--no-perf",
                "--log-disable",
                "--threads",
                threads,
                "--threads-batch",
                threads,
            ],
            {"HOME": "/tmp", "TMPDIR": "/tmp", "LC_ALL": "C"},
        )
    finally:
        os._exit(125)


def ready() -> bool:
    with socket.socket(socket.AF_UNIX) as engine:
        engine.settimeout(1)
        try:
            engine.connect(inference.ENGINE)
            engine.sendall(b"GET /health HTTP/1.0\r\nConnection: close\r\n\r\n")
            with http.client.HTTPResponse(engine) as reply:
                reply.begin()
                return reply.status == 200
        except (OSError, http.client.HTTPException):
            return False


def wait_for_model(children: list[int], fd: int, deadline: float) -> bool:
    # The unprivileged adapter owns HTTP. PID 1 can always cancel startup.
    until = min(deadline, screen.now() + 360)
    with os.fdopen(fd, "rb", buffering=0) as gate:
        while (left := until - screen.now()) > 0:
            readable, _, _ = select.select([*children, fd, 0], [], [], min(left, 0.5))
            if screen.now() >= until:
                break
            if any(child in readable for child in children):
                raise RuntimeError("Model startup failed")
            if 0 in readable:
                chunk = os.read(0, 4096)
                if not chunk or b"\x03" in chunk:
                    return False
            if fd in readable:
                if gate.read(1) != b"1":
                    raise RuntimeError("Model startup failed")
                return True
    raise TimeoutError("The inference worker did not start")


def adapter(chat: inference.Chat) -> tuple[int, int]:
    with socket.socket(socket.AF_INET) as listener:
        listener.bind(("127.0.0.1", 8080))
        listener.listen(1)
        read, write = os.pipe()
        child = os.fork()
        if child:
            os.close(write)
            return os.pidfd_open(child), read
        try:
            # Only the pre-bound listening socket crosses this boundary.
            os.dup2(listener.fileno(), 3)
            listener.detach()
            os.dup2(write, 4)
            os.closerange(5, os.sysconf("SC_OPEN_MAX"))
            with open("/dev/null", "r+b") as null:
                for fd in range(3):
                    os.dup2(null.fileno(), fd)
            assume(RELAY)
            while not ready():
                time.sleep(0.2)
            os.write(4, b"1")
            os.close(4)
            with socket.socket(fileno=3) as service:
                while True:
                    client, _ = service.accept()
                    with client:
                        inference.exchange(client, chat)
        finally:
            os._exit(125)


def reader(settings: Settings, control: socket.socket) -> tuple[int, review.Gate]:
    path = "/box/run/web.sock"
    requests, offers = socket.socketpair(type=socket.SOCK_SEQPACKET)
    with offers, socket.socket(socket.AF_UNIX) as listener:
        listener.bind(path)
        os.chown(path, UI, UI)
        os.chmod(path, 0o600)
        listener.listen(4)
        pid = os.fork()
        if pid:
            return os.pidfd_open(pid), review.Gate(
                requests, control, settings.tor is not None
            )
        try:
            os.dup2(listener.fileno(), 0)
            os.dup2(offers.fileno(), 1)
            os.dup2(os.open("/dev/null", os.O_WRONLY), 2)
            os.closerange(3, os.sysconf("SC_OPEN_MAX"))
            os.chroot("/reader")
            os.chdir("/")
            assume(1005)
            os.execve("/reader", ["reader"], {})
        finally:
            os._exit(125)


def console(settings: Settings) -> tuple[int, int]:
    master, slave = os.openpty()
    termios.tcsetwinsize(slave, termios.tcgetwinsize(0))
    os.fchown(slave, UI, UI)
    child = os.fork()
    if child:
        os.close(slave)
        return master, os.pidfd_open(child)
    try:
        os.login_tty(slave)
        os.closerange(3, os.sysconf("SC_OPEN_MAX"))
        os.chroot("/box")
        os.chdir("/work")
        assume(UI)
        configure(settings)
        os.execve(
            "/bin/codex",
            [
                "codex",
                "--no-daemon",
                "-c",
                f'model="{settings.model}"',
                "-c",
                'model_provider="local"',
                "-c",
                'model_catalog_json="/run/models.json"',
            ],
            {
                "HOME": "/home/guest",
                "CODEX_HOME": "/home/guest/.codex",
                "PATH": "/bin",
                "LANG": "C.UTF-8",
                "TERM": "xterm-256color",
                "COLORTERM": "truecolor",
                "CODEX_ALLOW_EMBEDDED_SERVER": "1",
                "CODEX_OFFLINE_WORKSPACE": "1",
                **({"CODEX_ENCLAVE_READER": "1"} if settings.web else {}),
                "XDG_RUNTIME_DIR": "/run/user/1000",
            },
        )
    finally:
        os._exit(125)


def stop(*_: object) -> None:
    os._exit(0)


def main() -> None:
    # As PID 1 we must opt in to signals. Exiting kills even unresponsive children.
    for signum in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
        signal.signal(signum, stop)
    control = None
    if sys.argv[3:] == ["web"]:
        control = socket.socket(fileno=os.dup(2))
        os.dup2(1, 2)
    os.umask(0o077)
    lock = os.open("/session.py", os.O_RDONLY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        print("An offline chat is already open.", flush=True)
        time.sleep(2)
        return
    settings = Settings.load(Path("/"))
    if control is not None and not settings.web:
        raise RuntimeError("Web profile disabled")
    settings = replace(settings, web=control is not None)
    deadline = float(sys.argv[2]) + 60 * settings.idle_minutes
    prepare()
    services = [workspace.start(UI, limit_sockets)]
    web_gate = None
    if control is not None:
        pid, web_gate = reader(settings, control)
        services.append(pid)
    try:
        chat = inference.Chat.load(settings, Path("/prompt.md"))
    except (OSError, ValueError):
        print("Check prompt.md: expected nonempty UTF-8 text up to 64 KiB.", flush=True)
        time.sleep(2)
        sys.exit(1)
    catalog_for(chat)
    print("Loading the local model…  Ctrl+C cancels.", flush=True)
    original = tty.setraw(0)
    try:
        model = worker(settings, sys.argv[1])
        relay, gate = adapter(chat)
        if not wait_for_model([model, relay, *services], gate, deadline):
            return
        termios.tcflush(0, termios.TCIFLUSH)
        terminal, client = console(settings)
        assume(SCREEN)
        screen.relay(
            terminal,
            [model, relay, *services, client],
            60 * settings.idle_minutes,
            deadline,
            web_gate,
        )
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError, OSError):
        # Never echo chat text, worker diagnostics or a traceback to a host log.
        with contextlib.suppress(OSError):
            os.write(2, b"\r\nOffline chat stopped. Check the local installation.\r\n")
        time.sleep(2)
        sys.exit(1)
