#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["websockets>=15,<17", "pyte>=0.8.2,<0.9"]
# ///
"""Run the real land binaries under a second, disconnected Linux sandbox."""

import argparse
import hashlib
import json
import os
import pty
import select
import shutil
import signal
import socket
import struct
import subprocess
import tempfile
import termios
import time
import tomllib
import zlib
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import cast
from uuid import uuid4

import pyte
from websockets.exceptions import InvalidStatus
from websockets.sync.client import unix_connect

HERE = Path(__file__).resolve().parent
ROOT = Path("/bench")
GATE = ROOT / "gate.sock"
STORE = ROOT / "store"
DESK = ROOT / "desktop"
CONFIG = DESK / ".config/codex-lands"
PROFILE = DESK / ".local/state/codex-lands/profile"
RECEIPTS = PROFILE / "log/ui-reload/receipts.jsonl"
ADDRESS = "127.0.0.1:18321"
ROLE = ROOT / "worker"
CHANNEL = Path("/var/lib/codex-lands/channels/production")
FIRST, SECOND, BROKEN, WRONG_CHANNEL = (CHANNEL / (digit * 64) for digit in "abcd")
type Json = dict[str, object]


def require(condition: object, reason: str) -> None:
    if not condition:
        raise RuntimeError(reason)


def write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


def executable(name: str) -> Path:
    path = shutil.which(name)
    if not path:
        raise RuntimeError(f"required program not found: {name}")
    return Path(path).resolve()


def outer(binaries: Path, interactive: bool) -> None:
    runtime = Path("/run/user") / str(os.getuid()) / "codex-1337"
    runtime.mkdir(mode=0o700, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="land-", dir=runtime) as directory:
        # Only synthetic state and the two packaged roles enter the exercise.
        command = [
            "bwrap",
            "--unshare-all",
            "--new-session",
            "--die-with-parent",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/run",
            "--dir",
            "/var/empty",
            "--setenv",
            "TERM",
            "xterm-256color",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "PYTHONPATH",
            "/packages",
        ]
        command.extend(["--bind", directory, str(ROOT), "--chdir", str(ROOT)])
        command.extend(["--setenv", "HOME", str(DESK)])

        def mount(source: Path, target: Path) -> None:
            command.extend(["--ro-bind", str(source.resolve(strict=True)), str(target)])

        directory_root = Path(directory)
        releases = directory_root / "releases"
        releases.mkdir()
        command.extend(["--bind", str(releases), str(CHANNEL)])
        for bundle in (FIRST, SECOND):
            mount(binaries / "codex-land", bundle / "bin/codex-land")
        uid, gid = os.getuid(), os.getgid()
        write(directory_root / "passwd", f"gate:x:{uid}:{gid}:Gate:{ROOT}:/bin/sh\n")
        write(directory_root / "group", f"gate:x:{gid}:\n")
        for path in ["passwd", "group"]:
            mount(directory_root / path, Path("/etc") / path)
        for app in ["mcp-depot", "mcp-run"]:
            mount(executable(app), ROLE / "bin" / app)
        worker = Path("/etc/codex-grants/current/depot/vauban/server")
        mount(
            worker if worker.is_file() else executable("vauban"), ROOT / "tools/vauban"
        )
        mount(binaries / "codex-land-server", ROLE / "bin/backend")
        mount(binaries / "codex-code-mode-host", ROLE / "bin/codex-code-mode-host")
        for module in ["websockets", "pyte", "wcwidth"]:
            origin = __import__(module).__file__
            if not origin:
                raise RuntimeError(f"missing package: {module}")
            source = Path(origin).parent
            mount(source, Path("/packages") / module)
            if module == "websockets":
                mount(source, ROLE / "bin/websockets")
        for name in [
            "enter",
            "share-preferences",
            "trial.py",
            "model.py",
            "relay.conf",
        ]:
            mount(HERE / name, Path("/suite") / name)
        command.extend(["/usr/bin/python3", "-SB", "/suite/trial.py", "--inside"])
        if interactive:
            command.append("--interactive")
        status = subprocess.run(
            command, check=False, timeout=None if interactive else 165
        ).returncode
        if status:
            raise SystemExit(f"isolated trial exited with status {status}")


@contextmanager
def child(
    *argv: str | Path, stdin: int = subprocess.DEVNULL
) -> Iterator[subprocess.Popen[bytes]]:
    with (
        (ROOT / f"{Path(argv[0]).name}.log").open("ab") as log,
        subprocess.Popen(
            argv, stdin=stdin, stdout=log, stderr=log, start_new_session=True
        ) as process,
    ):
        try:
            yield process
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)


def keypair(path: Path) -> str:
    subprocess.run(
        ["ssh-keygen", "-q", "-N", "", "-t", "ed25519", "-f", path], check=True
    )
    return " ".join(Path(str(path) + ".pub").read_text().split()[:2])


def enroll() -> Path:
    CONFIG.mkdir(parents=True, exist_ok=True)
    host = keypair(ROOT / "ssh_host")
    Path("/run/codex-lands").mkdir()
    token, peer = uuid4().hex[:24], uuid4().hex[:24]
    records = [
        {"id": token, "label": "dev", "address": ADDRESS, "directory": "/land/work"},
        {"id": peer, "label": "other", "address": "local", "directory": "/land/work"},
    ]
    public = keypair(CONFIG / (token + ".key"))
    write(CONFIG / (token + ".hosts"), f"{token} {host}\n")
    login = f"gate-{token}"
    write(ROOT / "keys" / login, f"restrict {public}\n")
    Path(f"/run/codex-lands/{login}.sock").symlink_to(GATE)
    (ROOT / "dev.relays").symlink_to(ROOT / f"{login}.log")
    with (ROOT / "passwd").open("a") as users:
        print(f"{login}:x:{os.getuid()}:{os.getgid()}:Gate:{ROOT}:/bin/sh", file=users)
    write(CONFIG / "controller.json", json.dumps(records))
    # Record the relay identity so the trial can interrupt its own connection.
    relay = (
        (HERE / "relay.conf")
        .read_text()
        .replace("ForceCommand exec", 'ForceCommand echo $$ >>"/bench/$USER.log"; exec')
    )
    write(
        ROOT / "sshd.conf",
        f"""ListenAddress {ADDRESS}
HostKey {ROOT}/ssh_host
PidFile {ROOT}/sshd.pid
AuthorizedKeysFile {ROOT}/keys/%u
{relay}
""",
    )
    return Path(f"/run/codex-lands/gate-{peer}.sock")


def png() -> bytes:
    def chunk(name: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + name
            + data
            + struct.pack(">I", zlib.crc32(name + data))
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">2I5B", 4, 4, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"\0" * 52))
        + chunk(b"IEND", b"")
    )


TWIN = str(uuid4())


def seed_twin(store: Path, label: str) -> None:
    # The same UUID on different servers is two distinct conversations.
    stamp = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(time.time() - 3600))
    path = (
        store
        / ".codex/sessions"
        / stamp[:10].replace("-", "/")
        / f"rollout-{stamp.replace(':', '-')}-{TWIN}.jsonl"
    )
    ts = stamp + "Z"
    message = f"twin-{label}"
    meta = {
        "id": TWIN,
        "session_id": TWIN,
        "timestamp": ts,
        "cwd": "/land/work",
        "originator": "codex",
        "cli_version": "0.180.0",
        "source": "cli",
        "model_provider": "openai",
    }
    lines = [
        ("session_meta", meta),
        (
            "response_item",
            {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": message}],
            },
        ),
        ("event_msg", {"type": "user_message", "message": message, "kind": "plain"}),
    ]
    write(
        path,
        "".join(
            json.dumps({"timestamp": ts, "type": kind, "payload": payload}) + "\n"
            for kind, payload in lines
        ),
    )


def select_release(bundle: Path) -> None:
    link = CHANNEL / "switch/new"
    link.parent.mkdir(exist_ok=True)
    link.symlink_to("../" + bundle.name)
    link.replace(link.with_name("current"))


def setup() -> None:
    for revision, bundle in enumerate((FIRST, SECOND, BROKEN), start=701):
        write(bundle / "distribution", f"tui_revision={revision}\n")
    (FIRST / "libexec").mkdir()
    shutil.copy(HERE / "enter", FIRST / "libexec")
    # Pause the first probe so typing can resume. The second accepts the
    # checkpoint but the actual renderer fails before it can take custody.
    failed = BROKEN / "bin/codex-land"
    write(
        failed,
        f"""#!/bin/sh
if [ "$1" = debug ]; then
    if [ ! -f /operator/profile/probing ]; then
        echo started >/operator/profile/probing
        sleep 0.5
    fi
    exec /opt/distributions/{FIRST.name}/bin/codex-land "$@"
fi
exit 1
""",
    )
    failed.chmod(0o700)
    write(WRONG_CHANNEL / "distribution", "channel=staging\ntui_revision=704\n")
    refused = WRONG_CHANNEL / "bin/codex-land"
    write(refused, "#!/bin/sh\ntouch /operator/profile/wrong-channel\nexit 1\n")
    refused.chmod(0o700)
    select_release(FIRST)
    shutil.copy(HERE / "enter", ROLE)
    # A fixture payload, never a switch in the installed service.
    write(
        ROLE / "bin/codex-land-server",
        """#!/bin/sh
/usr/bin/python3 -SB /opt/bin/model.py </dev/null &
exec /opt/bin/backend
""",
    )
    (ROLE / "bin/codex-land-server").chmod(0o700)
    shutil.copy(HERE / "model.py", ROLE / "bin")
    write(
        STORE / ".codex/config.toml",
        """model = "gpt-6.3-astra"
model_provider = "openai"
openai_base_url = "http://127.0.0.1:16328/v1"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false
approval_policy = "never"
sandbox_mode = "danger-full-access"
[mcp_servers.depot]
command = "/opt/bin/mcp-depot"
args = ["mcp","serve"]
[projects."/land/work"]
trust_level = "trusted"
""",
    )
    write(STORE / ".codex/auth.json", '{"OPENAI_API_KEY":"synthetic-key"}')
    # One operator, two workers. The host provider must not override either,
    # and the access material beside the UI settings must stay on the host.
    write(
        DESK / ".codex/config.toml",
        """model_provider = "operator-only"
model_verbosity = "low"
[features.multi_agent_v2]
default_wait_timeout_ms = 3600000
subagent_developer_instructions = "operator-only"
[wrangler]
default_claude_account = "operator-only"
[wrangler.farm]
reasoning_effort = "high"
instructions = "operator-only"
[tui]
status_line = ["codex-version", "thread-name", "current-dir"]
agents_overview_grouping = "project"
""",
    )
    subprocess.run([HERE / "share-preferences"], check=True)
    PROFILE.mkdir(parents=True)
    inbox = PROFILE.parent / "inbox"
    inbox.mkdir()
    (inbox / "sample.png").write_bytes(png())
    (PROFILE / "not-an-upload.png").write_bytes(png())
    (inbox / "indirect.png").symlink_to("/operator/profile/not-an-upload.png")
    write(DESK / "private", "desktop-only")
    write(ROOT / "other/private", "sibling-only")


class Session:
    def __init__(self, gate: Path = GATE) -> None:
        self.client = unix_connect(
            str(gate), open_timeout=20, compression=None, max_size=32 * 1024 * 1024
        )
        self.id = 0
        self.ask(
            "initialize",
            clientInfo={"name": "codex-tui", "version": "0.180.0"},
            capabilities={"experimentalApi": True},
        )
        self.client.send(json.dumps({"method": "initialized"}))

    def ask(self, method: str, *, refusal: bool = False, **params: object) -> Json:
        self.id += 1
        self.client.send(
            json.dumps({"method": method, "params": params, "id": self.id})
        )
        while True:
            msg = json.loads(self.client.recv(timeout=30))
            if msg.get("id") == self.id and "method" not in msg:
                if refusal:
                    require("error" in msg, f"{method} unexpectedly allowed")
                    return cast(Json, msg["error"])
                require("error" not in msg, f"{method} {msg.get('error')}")
                return cast(Json, msg["result"])


def check_backend() -> None:
    api = Session()
    try:
        with unix_connect(
            str(GATE), uri="ws://localhost/daemon/shutdown", open_timeout=4
        ):
            raise RuntimeError("land allowed daemon control")
    except InvalidStatus as denied:
        require(denied.response.status_code == 403, "unexpected control-plane response")
    for method in ("remoteControl/enable", "remoteControl/pairing/start"):
        error = api.ask(method, refusal=True)
        require(error.get("code") == -32603 and "unavailable" in str(error), str(error))
    write(
        STORE / "build.sh",
        """set -e
test ! -e /bench/desktop/private
test ! -e /bench/other/private
test ! -e /operator
test ! -e /etc/codex-lands
test ! -e /run/dbus
test ! -e /run/systemd
test ! -e /dev/tty1
test ! -e /dev/dri
test -z "$DISPLAY$SSH_AUTH_SOCK$DBUS_SESSION_BUS_ADDRESS"
test "$(stat -c %a /run/user/$(id -u))" = 700
grep -q '^NoNewPrivs:[[:space:]]*1' /proc/self/status
grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status
python3 -I -c 'import socket;assert socket.if_nameindex()==[(1, "lo")]'
test ! -e '/tmp/operator'
git init -q app
git init -q library
echo 'int twice(int x){return x;}' >library/lib.c
git -C library add lib.c
echo 'int twice(int x){return x+x;}' >library/lib.c
git -C library diff --no-ext-diff
echo 'extern int twice(int); int main(void){return twice(21)!=42;}' >app/main.c
cc -o app/demo app/main.c library/lib.c
./app/demo && echo verified-build
""",
    )
    api.client.close()


def check_review() -> None:
    api = Session()
    try:
        for legacy, reviewer in ((":read-only", "user"), (":workspace", "auto_review")):
            start = api.ask(
                "thread/start",
                cwd="/land/work",
                permissions=legacy,
                approvalPolicy="on-request",
                approvalsReviewer=reviewer,
            )
            thread = cast(Json, start["thread"])["id"]
            api.ask(
                "turn/start",
                threadId=thread,
                input=[{"type": "text", "text": "migration-fixture"}],
            )
            while True:
                message = json.loads(api.client.recv(timeout=30))
                if (
                    message.get("method") == "turn/completed"
                    and message["params"]["threadId"] == thread
                ):
                    break
            api.ask("thread/unload", threadId=thread)
            resumed = api.ask("thread/resume", threadId=thread)
            active = cast(Json, resumed["activePermissionProfile"])
            require(active["id"] == ":land-review", f"{legacy} restored as {active}")
            require(resumed["approvalsReviewer"] == reviewer, "changed reviewer")
            require(
                resumed["approvalPolicy"] == "on-request", "changed approval policy"
            )
            api.ask("thread/unload", threadId=thread)
    finally:
        api.client.close()
    print("cold resume migrated both legacy profiles and kept reviewers", flush=True)


def depot() -> None:
    binary = ROOT / "tools/vauban"
    with binary.open("rb") as stream:
        checksum = hashlib.file_digest(stream, "sha256").hexdigest()
    generation = "1" * 64
    release = Path(".local/share/mcp-depot/servers/vauban")
    bundle = release / "releases" / generation
    live = Path("/land") / bundle
    (STORE / bundle).mkdir(parents=True)
    shutil.copy(binary, STORE / bundle / "server")
    (STORE / bundle / "server").chmod(0o700)
    manifest = {
        "schema": 1,
        "server": "vauban",
        "generation": generation,
        "binary_sha256": checksum,
        "executable": str(live / "server"),
        "arguments": ["mcp", "serve"],
        "state": {"mode": "versioned", "readable": [2, 3, 4], "writable": 4},
        "provenance": {
            "repository": "/land/work",
            "commit": "1" * 40,
            "cargo_lock_sha256": "2" * 64,
            "rustc": "fixture",
            "built_at": "2026-01-02T00:00:00Z",
        },
    }
    write(STORE / bundle / "manifest.json", json.dumps(manifest))
    write(
        STORE / release / "current.json",
        json.dumps({"schema": 1, "manifest": str(live / "manifest.json")}),
    )
    write(
        STORE / ".local/state/mcp-depot/catalog.toml",
        'schema = 1\n[servers.vauban]\ntransport = "local"\nrelease = "vauban"\n',
    )


class Terminal:
    def __init__(self, *args: str) -> None:
        self.screen = pyte.Screen(132, 41)
        self.stream = pyte.ByteStream(self.screen)
        self.captured = bytearray()
        master, slave = pty.openpty()
        self.fd = master
        try:
            termios.tcsetwinsize(slave, (41, 132))
            self.process = subprocess.Popen(
                [FIRST / "libexec/enter", "controller", *args],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                start_new_session=True,
            )
        finally:
            os.close(slave)

    def close(self) -> None:
        if self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGTERM)
        self.process.wait(6)
        os.close(self.fd)

    def send(self, text: str) -> None:
        os.write(self.fd, text.encode())

    def submit(self, text: str) -> None:
        self.send("\x1b[200~" + text + "\x1b[201~")
        self.wait(text)
        self.send("\r")

    def wait(self, text: str, timeout: float = 14) -> None:
        deadline = time.monotonic() + timeout
        while (left := deadline - time.monotonic()) > 0:
            if text in "\n".join(
                " ".join(line.split()) for line in self.screen.display
            ):
                return
            if not select.select([self.fd], [], [], min(left, 0.3))[0]:
                continue
            try:
                data = os.read(self.fd, 65536)
            except OSError:
                break
            if not data:
                break
            self.captured.extend(data)
            self.stream.feed(data)
            if b"\x1b[6n" in data:
                self.send("\x1b[1;1R")
        lines = [line.rstrip() for line in self.screen.display if line.strip()]
        if RECEIPTS.is_file():
            print(RECEIPTS.read_text()[-1200:], flush=True)
        raise RuntimeError(
            f"waiting for {text!r}, client={self.process.poll()}, screen={(lines[:9] + lines[-6:])!r}"
        )


def wait_for(path: Path, marker: str, *, timeout: float = 14) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists() and marker in path.read_text():
            return
        time.sleep(0.05)
    raise RuntimeError(f"no {marker} in {path}")


def cut_ssh() -> int:
    relays = (ROOT / "dev.relays").read_text().splitlines()
    pid = int(relays[-1])
    with os.fdopen(os.pidfd_open(pid), "rb", buffering=0) as handle:
        require(
            Path(f"/proc/{pid}/exe").resolve() == Path("/usr/bin/ncat"),
            "relay already ended",
        )
        signal.pidfd_send_signal(handle.fileno(), signal.SIGTERM)
    return len(relays)


def refuse(*args: str) -> None:
    client = Terminal(*args)
    try:
        require(client.process.wait(5) in (1, 2), f"unexpected admission: {args}")
    finally:
        client.close()


def admission() -> None:
    names = subprocess.check_output(
        [FIRST / "libexec/enter", "controller", "list-lands"],
        stdin=subprocess.DEVNULL,
        timeout=5,
    )
    require(names == b"dev\nother\n", "expected --land names in roster order")
    for args in [
        ("--land", "dev", "list-lands"),
        ("--host",),
        ("--operator",),
        ("--no-daemon",),
        ("exec",),
        ("--land", "missing"),
        ("--cd", "relative"),
        ("--remote", "ssh://dev"),
    ]:
        refuse(*args)
    path = CONFIG / "controller.json"
    saved = path.read_bytes()
    a, b = json.loads(saved)
    for invalid in [
        [],
        [a, a | {"label": "peer"}],
        [a, b | {"label": "DEV"}],
        [b | {"id": "dev"}],
        [b | {"user": "self"}],
    ]:
        write(path, json.dumps(invalid))
        refuse()
    path.write_bytes(saved)
    require(not any(ROOT.glob("gate-*.log")), "unadmitted client connected")
    print("closed roster and controller-only CLI passed", flush=True)


def ui(stack: ExitStack) -> None:
    term = Terminal("--land", "dev")
    stack.callback(term.close)
    term.wait("@dev")
    term.wait("/land/work")
    term.wait("tui-701")
    term.send("unsent-before-chat")
    term.wait("unsent-before-chat")
    mapping = CONFIG / "controller.json"
    original_roster = mapping.read_bytes()
    write(mapping, json.dumps([json.loads(original_roster)[1] | {"label": "dev"}]))
    select_release(SECOND)
    term.wait("tui-702", timeout=29)
    term.wait("unsent-before-chat")
    term.wait("/land/work")
    mapping.write_bytes(original_roster)
    term.send("\x15")
    print("idle controller rollover retained the unsent first draft", flush=True)
    for refused in ("/operator/profile/not-an-upload.png", "/inbox/indirect.png"):
        term.send("\x1b[200~" + refused + "\x1b[201~")
        term.wait(refused)
        term.send("\x15")
    term.submit("isolation-trial")
    term.wait("Land receipt")
    result = (STORE / "result").read_text()
    require("verified-build" in result and "default_project" in result, result[:850])
    print(
        "TUI → model → Code Mode → two-project build and Depot → model passed",
        flush=True,
    )
    term.send("/permissions")
    term.wait("/permissions")
    term.send("\r")
    term.wait("Action review")
    term.wait("Ask me")
    term.wait("Approve for me")
    term.wait("Full Access")
    term.send("\x1b[H\r")
    term.wait("selection requested: Ask me")
    term.submit("hold-fixture")
    wait_for(STORE / "requests", "hold-fixture")
    term.send("unsent-canary")
    term.wait("unsent-canary")
    relays = cut_ssh()
    deadline = time.monotonic() + 12
    while len((ROOT / "dev.relays").read_text().splitlines()) <= relays:
        require(time.monotonic() < deadline, "no reconnect")
        time.sleep(0.05)
    write(STORE / "release", "ok")
    term.wait("Held receipt")
    term.wait("unsent-canary")
    select_release(BROKEN)
    wait_for(PROFILE / "probing", "started")
    term.send("-typing")
    term.wait("unsent-canary-typing")
    wait_for(RECEIPTS, "deferred")
    wait_for(RECEIPTS, "fallback_ready")
    term.screen.reset()
    term.wait("tui-702")
    term.wait("unsent-canary-typing")
    term.wait("Held receipt")
    print("failed replacement restored the chat and draft", flush=True)
    records = (STORE / "requests").read_text()
    require("unsent-" not in records, "draft left the controller")
    require(
        sum("hold-fixture" in line for line in records.splitlines()) == 1,
        "replayed turn",
    )
    require(
        b"\x1b]52;c;bm8=" not in term.captured
        and b"\xe2\x80\xae" not in term.captured
        and b"\x1b]8;;" not in term.captured,
        "remote terminal controls survived",
    )
    print("reattached with unsent draft and no replay", flush=True)
    api = Session()
    stack.callback(api.client.close)
    rows = cast(list[Json], api.ask("thread/list", limit=10)["data"])
    rows = [row for row in rows if row["id"] != TWIN]
    require(len(rows) == 1 and rows[0]["cwd"] == "/land/work", str(rows)[:350])
    original = rows[0]["id"]
    response = api.ask(
        "thread/fork", threadId=original, name="probe-fork", excludeTurns=True
    )
    fork = cast(Json, response["thread"])
    require(fork["id"] != original and fork["cwd"] == "/land/work", "wrong fork")
    print("forked on the source installation", flush=True)
    term.send("\x15")
    term.send("\x1bm")
    term.wait("Mark chat")
    term.send("q")
    term.wait("[q] @dev")
    mark = (PROFILE / "chat-marks.json").read_text()
    require(
        json.loads((CONFIG / "controller.json").read_bytes())[0]["id"] in mark
        and '"Land"' in mark,
        "alias persisted as address",
    )
    term.send("\x1b[200~/inbox/sample.png\x1b[201~")
    term.wait("[Image #1]")
    term.submit("upload-proof")
    wait_for(STORE / "requests", "upload-proof")
    records = (STORE / "requests").read_text()
    require(
        "data:image/" in records and "/inbox/sample.png" not in records,
        "image did not travel as selected bytes",
    )
    require(not (ROOT / "other/requests").exists(), "peer received unexpected work")
    print("mark bound by installation; explicit image upload passed", flush=True)
    term.send("\x15")
    select_release(WRONG_CHANNEL)
    term.send("/reload")
    term.wait("/reload")
    term.send("\r")
    term.wait("Not the selected Lands UI")
    require(not (PROFILE / "wrong-channel").exists(), "probed another channel")
    select_release(FIRST)
    term.send("/reload")
    term.wait("/reload")
    term.send("\r")
    term.wait("tui-701")
    term.wait("Land receipt")
    wait_for(RECEIPTS, '"build":"aaaaaaaaaaaa"')
    manual = [json.loads(line) for line in RECEIPTS.read_text().splitlines()]
    require(
        any(r["trigger"] == "manual" and r["outcome"] == "ready" for r in manual),
        "manual reload did not commit",
    )
    print("wrong channel refused before probe; manual rollback passed", flush=True)
    term.send("!! echo local-probe")
    term.wait("echo local-probe")
    time.sleep(0.15)
    term.send("\r")
    term.wait("Local shell disabled")
    require(
        "local-probe" not in (STORE / "requests").read_text(), "!! sent as a prompt"
    )


def browser(stack: ExitStack) -> None:
    other = Terminal("--land", "other", "--cd", "/land/work")
    try:
        other.wait("@other")
        other.submit("other-chat")
        other.wait("Land receipt")
    finally:
        other.close()
    listing = Terminal("agents")
    stack.callback(listing.close)
    listing.wait("probe-fork")
    listing.wait("@other other-chat")
    listing.wait("@dev twin-dev")
    listing.wait("@other twin-peer")
    listing.send("\x13")
    shared = DESK / ".codex/config.toml"
    wait_for(shared, 'agents_overview_grouping = "status"')
    require(
        shared.is_symlink() and "operator-only" in shared.read_text(),
        "grouping edit replaced the shared config or dropped host settings",
    )
    defaults = PROFILE.parent / "defaults/config.toml"
    require(
        tomllib.loads(defaults.read_text())
        == {
            "model_verbosity": "low",
            "features": {"multi_agent_v2": {"default_wait_timeout_ms": 3600000}},
            "wrangler": {"farm": {"reasoning_effort": "high"}},
        },
        "incorrect worker projection",
    )
    print("shared settings, writeback and worker projection passed", flush=True)
    listing.send("\x06other-chat")
    listing.wait("› ■ @other other-chat")
    listing.send("\r")
    listing.wait("Ask Codex")
    listing.wait("@other")
    # Type at the first composer frame, without waiting for replay.
    listing.submit("peer-followup")
    wait_for(ROOT / "other/requests", "peer-followup", timeout=6)
    require(
        "peer-followup" not in (STORE / "requests").read_text(),
        "lost backend on switch",
    )
    print("peer switch preserved routing with duplicate IDs", flush=True)
    listing.wait("Ask Codex")
    listing.send("unsent-peer")
    listing.wait("unsent-peer")
    select_release(SECOND)
    listing.wait("tui-702")
    listing.wait("@other")
    listing.wait("peer-followup")
    listing.wait("unsent-peer")
    listing.send("\x15")
    print("idle rollover rejoined the selected local peer", flush=True)
    listing.submit("approval-fixture")
    listing.wait("Yes, proceed")
    listing.wait("@other")
    require(not (ROOT / "other/approved").exists(), "approval was not held")
    # The prompt gate deliberately discards keys buffered during first paint.
    time.sleep(0.25)
    listing.send("\x1b")
    listing.wait("Ask Codex")
    require(not (ROOT / "other/approved").exists(), "cancelled command ran")
    require(
        "approval-fixture" not in (STORE / "requests").read_text(),
        "restored peer request went to the launch land",
    )
    select_release(FIRST)
    print("operator prompt and refusal passed", flush=True)


def replace_installation(stack: ExitStack) -> None:
    stale = Terminal("--land", "dev")
    stack.callback(stale.close)
    stale.wait("@dev")
    stale.send("stale-draft")
    stale.wait("stale-draft")
    mapping = CONFIG / "controller.json"
    records = json.loads(mapping.read_bytes())
    changed = records[1] | {"label": "dev"}
    keyfile = ROOT / "keys" / ("gate-" + records[0]["id"])
    keyfile.unlink()
    cut_ssh()
    write(mapping, json.dumps([changed]))
    stale.wait("Permission denied", timeout=10)
    stale.wait("stale-draft")
    stale.send("\r")
    fresh = Terminal("--land", "dev", "--cd", "/land/work")
    stack.callback(fresh.close)
    fresh.wait("@dev")
    fresh.submit("fresh-request")
    fresh.wait("Land receipt")
    requests = (ROOT / "other/requests").read_text()
    require(
        "fresh-request" in requests and "stale-draft" not in requests,
        "replacement inherited input",
    )
    require(
        "stale-draft" not in (STORE / "requests").read_text(),
        "old client submitted on reconnect",
    )
    fresh.send("\x1bj")
    fresh.wait("Jump to chat")
    fresh.send("q")
    fresh.wait("unavailable")
    require(not (ROOT / "other/approved").exists(), "late approval after disconnect")
    print("replacement did not inherit stale input or bookmarks", flush=True)


def launch_worker(
    stack: ExitStack, store: Path, endpoint: Path
) -> subprocess.Popen[bytes]:
    sock = stack.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_STREAM))
    sock.bind(str(endpoint))
    sock.listen()
    return stack.enter_context(
        child(ROLE / "enter", "worker", store, stdin=sock.fileno())
    )


def inner(interactive: bool) -> None:
    require(HERE == Path("/suite") and Path.cwd() == ROOT, "launch the outer trial")
    os.umask(0o077)
    require(
        socket.if_nameindex() == [(1, "lo")] and os.getuid() != 0,
        "disconnected test namespace required",
    )
    setup()
    local_gate = enroll()
    depot()
    write(Path("/tmp/operator"), "test")
    with ExitStack() as stack:
        shutil.copytree(STORE, ROOT / "other", dirs_exist_ok=True)
        seed_twin(STORE, "dev")
        seed_twin(ROOT / "other", "peer")
        config = ROOT / "other/.codex/config.toml"
        write(
            config,
            config.read_text()
            .replace('"never"', '"on-request"')
            .replace(
                'sandbox_mode = "danger-full-access"',
                'default_permissions = ":land-review"',
            ),
        )
        server = launch_worker(stack, STORE, GATE)
        peer = launch_worker(stack, ROOT / "other", local_gate)
        ssh = stack.enter_context(
            child("/usr/bin/sshd", "-D", "-e", "-f", ROOT / "sshd.conf")
        )
        check_backend()
        if interactive:
            print(
                "Offline demo. Send isolation-trial to run the build. /quit discards both lands.",
                flush=True,
            )
            write(STORE / "release", "ok")
            subprocess.run([FIRST / "libexec/enter", "controller"], check=True)
            return
        print("server lifecycle and pairing refusals passed", flush=True)
        write(STORE / "test-controls", "")
        admission()
        with ExitStack() as visit:
            ui(visit)
        with ExitStack() as visit:
            browser(visit)
        with ExitStack() as visit:
            replace_installation(visit)
        check_review()
        require(
            server.poll() is None and peer.poll() is None and ssh.poll() is None,
            "services exited",
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument(
        "--bin-dir",
        type=Path,
        default=HERE / "bin",
        help="directory containing the three pilot binaries",
    )
    parser.add_argument(
        "--interactive",
        action="store_true",
        help="open a disposable controller against the synthetic model",
    )
    args = parser.parse_args()
    if args.inside:
        inner(args.interactive)
    elif args.bin_dir.is_dir():
        outer(args.bin_dir, args.interactive)
    else:
        parser.error("pass --bin-dir with the compiled binaries")
