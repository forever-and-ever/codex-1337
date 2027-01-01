#!/usr/bin/python3 -ISB
"""Launch the trusted terminal. A click may open a URL or view one project file."""

import hashlib
import json
import os
import pwd
import re
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import urllib.parse
from pathlib import Path

PACKAGE = Path(__file__).resolve().parent.parent
HOME = Path.home()
VIEWS = HOME / "programming/lands"
MAX_SOURCE = 16 * 1024 * 1024


def mount_id(fd: int) -> str:
    # ID-mapped bind mounts can share a device number. Compare the actual
    # open mounts, not st_dev or the spelling of the path.
    for field in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines():
        if field.startswith("mnt_id:"):
            return field.split(":", 1)[1].strip()
    raise OSError("Cannot identify desktop mount")


def destination(cwd: Path, routes: dict[str, tuple[Path, Path]]) -> list[str]:
    if not any(cwd.is_relative_to(view) for _, view in routes.values()):
        if cwd != VIEWS and cwd.is_relative_to(VIEWS):
            raise SystemExit("No land owns this directory.")
        return []

    def mount(path: Path) -> str:
        fd = os.open(path, os.O_DIRECTORY | os.O_PATH | os.O_NOFOLLOW)
        try:
            return mount_id(fd)
        finally:
            os.close(fd)

    # Walk up to the nearest mount. A view can also be mounted below a
    # different land; never fall through to the containing land.
    active = mount(cwd)
    top = cwd
    while top != top.parent and mount(top.parent) == active:
        top = top.parent
    for root, view in routes.values():
        try:
            if top.samefile(view):
                return ["--land", view.name, "--cd", str(root / cwd.relative_to(top))]
        except FileNotFoundError:
            continue
    raise SystemExit("Not a registered land mount.")


def snapshot(directory: Path, relative: Path) -> bytes:
    """Resolve beneath a mapped view. Never hand a live land path to an interpreter."""
    if (
        relative.is_absolute()
        or not relative.parts
        or ".." in relative.parts
        or subprocess.run(
            ["/usr/bin/mountpoint", "-q", "--", directory], check=False
        ).returncode
        != 0
    ):
        raise ValueError("not a mounted project")
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY
    handle = os.open(directory, flags)
    try:
        origin = mount_id(handle)
        for part in relative.parts[:-1]:
            nested = os.open(part, flags, dir_fd=handle)
            os.close(handle)
            handle = nested
            if mount_id(handle) != origin:
                raise ValueError("not in this view")
        fd = os.open(
            relative.name,
            os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY,
            dir_fd=handle,
        )
    finally:
        os.close(handle)
    with os.fdopen(fd, "rb") as source:
        if mount_id(fd) != origin or not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("not a file")
        data = source.read(MAX_SOURCE + 1)
    if len(data) > MAX_SOURCE or b"\0" in data:
        raise ValueError("not a small text file")
    data.decode("utf-8")
    return data


def view(data: bytes, line: str, runtime: Path) -> None:
    with tempfile.NamedTemporaryFile(dir=runtime, suffix=".txt") as file:
        file.write(data)
        file.flush()
        env = {k: v for k, v in os.environ.items() if not k.startswith("LESS")}
        env["LESSSECURE"] = "1"
        subprocess.run(
            [
                "/usr/bin/alacritty",
                "--title",
                "Codex · source",
                "-e",
                "/usr/bin/less",
                f"+{line}",
                "--",
                file.name,
            ],
            env=env,
            cwd=HOME,
            stdin=subprocess.DEVNULL,
            check=False,
        )


def follow(request: bytes, routes: dict[str, tuple[Path, Path]], runtime: Path) -> None:
    installation, target = json.loads(request)
    if not isinstance(target, str) or not target.isprintable():
        raise ValueError("invalid address")
    url = urllib.parse.urlsplit(target)
    if (
        url.scheme in {"https", "http"}
        and url.hostname
        and target.lower().startswith(("http://", "https://"))
    ):
        opener = subprocess.Popen(
            ["/usr/bin/xdg-open", target],
            cwd=HOME,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        threading.Thread(target=opener.wait, daemon=True).start()
        return
    if url.scheme != "file" or url.netloc or url.query or installation not in routes:
        raise ValueError("not an installed project")
    root, directory = routes[installation]
    path = urllib.parse.unquote(url.path, errors="strict")
    matched = re.fullmatch(r"(.+?)(?:(:|#L)([0-9]{1,8})(?::[0-9]+)?)?", path)
    if not matched:
        raise ValueError("invalid source location")
    path, _, line = matched.groups()
    data = snapshot(directory, Path(path).relative_to(root))
    threading.Thread(
        target=view, args=(data, line or "1", runtime), daemon=True
    ).start()


def serve(
    listener: socket.socket, routes: dict[str, tuple[Path, Path]], runtime: Path
) -> None:
    while True:
        try:
            client, _ = listener.accept()
        except OSError:
            return
        with client:
            client.settimeout(2)
            try:
                with client.makefile("rb") as stream:
                    raw = stream.read(65537)
                if len(raw) > 65536:
                    raise ValueError("oversized link")
                follow(raw, routes, runtime)
                client.sendall(b"\1")
            except (OSError, ValueError, TypeError, RecursionError):
                try:
                    client.sendall(b"\0")
                except OSError:
                    pass


# Only the terminal controller receives this socket. File links and model
# output cannot select operations on it.
FACTORY = Path("/opt/codex-lands/create")
ROSTER = HOME / ".config/codex-lands/controller.json"


def unavailable(message: str) -> dict[str, str]:
    return {"status": "error", "message": message}


def offer(request: dict) -> dict[str, str]:
    # Snapshot the roster before planning. The installer compares it again
    # under the publication lock, after the operator decides.
    installer = FACTORY / "provision.py"
    if not installer.is_file():
        return unavailable("Land creation is not installed on this desktop.")
    roster = ROSTER.read_bytes()
    raw = json.dumps(request).encode()
    plan = subprocess.run(
        [PACKAGE / "bin/codex-land", "--plan", ROSTER],
        input=raw,
        capture_output=True,
        cwd=HOME,
        timeout=15,
        check=False,
    )
    if plan.returncode:
        return unavailable("Check the land name and choices. Names must be unique.")
    spec = json.loads(plan.stdout)
    target = spec["append_after_checks"]
    access = spec["initial_access"]
    developer = spec["git"]["mode"] == "developer"
    label = target["label"]
    providers = ",".join(k for k, v in access["providers"].items() if v)
    depot = ",".join(access["depot"])
    login = spec["locked_user"]
    if not providers:
        return unavailable("Choose a provider before creating the land.")
    if ROSTER.read_bytes() != roster:
        return unavailable(
            "The land list changed. Reopen Codex before creating a land."
        )
    git = (
        "Shared GitHub repo login; register a new public signing key."
        if developer
        else "No Git credentials."
    )
    reason = (
        f"Create {label} as {login} with Full Access inside its own home. "
        f"Providers: {providers}. Depot: {depot or 'none'}. {git} "
        "Install services, storage, desktop view, backup and Slurm. "
        "Desktop installs require separate approval."
    )
    result = subprocess.run(
        [
            HOME / ".local/bin/codex-sudo",
            "--reason",
            reason,
            "--",
            "/usr/bin/python3",
            "-ISB",
            installer,
            "create",
            label,
            target["id"],
            providers,
            depot or "-",
            spec["git"]["mode"],
            hashlib.sha256(roster).hexdigest(),
            PACKAGE.name,
            hashlib.sha256(
                installer.read_bytes() + (FACTORY / "site.json").read_bytes()
            ).hexdigest(),
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        cwd=HOME,
        start_new_session=True,
        check=False,
    )
    # The roster commit, not a successful dialog or a zero exit, is the receipt.
    if json.loads(ROSTER.read_bytes()) == [*json.loads(roster), target]:
        return {"status": "ready", "id": target["id"]}
    for line in result.stdout.decode(errors="replace").splitlines():
        if line.startswith("Stopped: ") and line.isprintable():
            return unavailable(line[:240])
    if result.returncode:
        return unavailable("No land created. Check desktop approval and try again.")
    return unavailable("No confirmation. Check Agents in a new window before retrying.")


def setup(listener: socket.socket) -> None:
    created: dict[str, str] = {}
    while True:
        try:
            client, _ = listener.accept()
        except OSError:
            return
        with client:
            client.settimeout(5)
            try:
                with client.makefile("rb") as stream:
                    raw = stream.read(4097)
                if len(raw) > 4096:
                    raise ValueError("oversized request")
                match json.loads(raw):
                    case {"create": dict() as request}:
                        reply = offer(request)
                        if reply["status"] == "ready":
                            created[reply["id"]] = request["name"]
                    case {"open": {"name": str() as name, "id": str() as key}} if (
                        created.get(key) == name
                    ):
                        if not any(
                            row["label"] == name and row["id"] == key
                            for row in json.loads(ROSTER.read_bytes())
                        ):
                            raise ValueError("installation changed")
                        child = subprocess.Popen(
                            [
                                "/usr/bin/alacritty",
                                "-e",
                                HOME / ".local/bin/codex",
                                "--land",
                                name,
                            ],
                            cwd=HOME,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            start_new_session=True,
                        )
                        threading.Thread(target=child.wait, daemon=True).start()
                        del created[key]
                        reply = {"status": "opened"}
                    case _:
                        raise ValueError("unknown action")
            except (
                OSError,
                ValueError,
                KeyError,
                TypeError,
                RecursionError,
                subprocess.SubprocessError,
            ):
                reply = unavailable(
                    "Desktop setup failed. Check the installation in a new window."
                )
            try:
                client.sendall(json.dumps(reply).encode())
            except OSError:
                pass


def batch(arguments: list[str]) -> int:
    if arguments[:1] != ["run"]:
        raise SystemExit("Use codex exec run --help for desktop jobs.")
    user = pwd.getpwuid(os.getuid())
    runtime = Path("/run/user") / str(user.pw_uid)
    # Keep the caller's cwd for named inputs and outputs. The model starts
    # at / with no project. Even arg0's early .env lookup sees a fresh home.
    with tempfile.TemporaryDirectory(prefix="codex-batch-", dir=runtime) as profile:
        env = {
            "HOME": user.pw_dir,
            "USER": user.pw_name,
            "CODEX_HOME": profile,
            "XDG_RUNTIME_DIR": str(runtime),
            "PATH": "/usr/bin",
            "LANG": "C.UTF-8",
        }
        for key in (
            "CODEX_DISABLE_TOOLS",
            "DISPLAY",
            "XAUTHORITY",
            "WAYLAND_DISPLAY",
            "SSH_CONNECTION",
            "SSH_TTY",
        ):
            if key in os.environ:
                env[key] = os.environ[key]
        with subprocess.Popen(
            [PACKAGE / "bin/codex", "--host-batch", *arguments[1:]], env=env
        ) as job:
            # A caller such as timeout may terminate just the launcher.
            def forward(signum: int, _frame: object) -> None:
                job.send_signal(signum)

            for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
                signal.signal(sig, forward)
            return job.wait()


def launch(arguments: list[str]) -> int:
    if arguments[:1] == ["exec"]:
        return batch(arguments[1:])
    if arguments and arguments[0] in ("--host", "--operator"):
        # A resume must not promote a Host transcript into an Operator session.
        os.chdir(HOME)
        profile = HOME / ".local/state/codex-lands" / arguments[0][2:]
        if arguments[0] == "--operator":
            profile.mkdir(mode=0o700, parents=True, exist_ok=True)
            if (
                profile.resolve(strict=True) != profile
                or profile.stat().st_uid != os.getuid()
                or profile.stat().st_mode & 0o077
            ):
                raise SystemExit("Operator needs a private profile directory.")
            os.environ["CODEX_SQLITE_HOME"] = str(profile)
        os.environ["CODEX_HOME"] = str(profile)
        os.execv(PACKAGE / "bin/codex", ["codex", *arguments])
    if arguments in (["--version"], ["-V"], ["login"], ["login", "status"], ["logout"]):
        os.chdir(HOME)
        os.execv(PACKAGE / "bin/codex", ["codex", *arguments])
    entries = json.loads((HOME / ".config/codex-lands/controller.json").read_bytes())
    routes = {
        row["id"]: (
            Path(row["directory"]),
            (HOME if row.get("view") == "home" else VIEWS) / row["label"],
        )
        for row in entries
        if row["address"] == "local" and re.fullmatch(r"[A-Za-z0-9_-]+", row["label"])
    }
    if not arguments:
        arguments = destination(Path.cwd(), routes)
    runtime = Path("/run/user") / str(os.getuid())
    with (
        tempfile.TemporaryDirectory(prefix="codex-ui-", dir=runtime) as scratch,
        socket.socket(socket.AF_UNIX) as listener,
        socket.socket(socket.AF_UNIX) as creation,
    ):
        creation.bind(str(Path(scratch) / "create-land"))
        creation.listen(2)
        threading.Thread(target=setup, args=(creation,), daemon=True).start()
        listener.bind(str(Path(scratch) / "open"))
        listener.listen(8)
        threading.Thread(
            target=serve, args=(listener, routes, runtime), daemon=True
        ).start()
        with subprocess.Popen(
            [PACKAGE / "libexec/enter", "controller", *arguments],
            cwd=HOME,
            env=os.environ | {"LAND_DESKTOP": scratch},
        ) as child:
            try:
                return child.wait()
            except KeyboardInterrupt:
                return child.wait()


if __name__ == "__main__":
    raise SystemExit(launch(sys.argv[1:]))
