"""Own the local Codex daemon integration independently of any frontend."""

import argparse
import fcntl
import os
import shlex
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

UNITS = (
    "codex-app-server.service",
    "codex-app-server-refresh.service",
    "codex-app-server-refresh.path",
)
STAGING_UNIT = "codex-app-server-staging.service"
STAGING_LAUNCHER = "codex-staging"


def nspid(process: Path) -> list[str]:
    for line in (process / "status").read_text().splitlines():
        if line.startswith("NSpid:"):
            return line.split()[1:]
    raise OSError(f"cannot read PID namespaces: {process}")


def host_live_binaries(shipped: set[str]) -> set[Path]:
    # The host user manager is the existing local integration boundary. Two
    # processes inside a sandbox (including its PID 1) prove nothing about it.
    # SO_PEERCRED reports PID 0 when that manager is outside our PID namespace.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as manager:
        manager.connect(f"/run/user/{os.getuid()}/systemd/private")
        pid, uid, _ = struct.unpack(
            "3i",
            manager.getsockopt(
                socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i")
            ),
        )
        proc = Path("/proc")
        # NSpid, unlike ns/pid, stays readable for the non-dumpable manager. A
        # single entry places a process in the namespace this procfs serves.
        if (
            pid <= 0
            or uid != os.getuid()
            or nspid(proc / "self") != [str(os.getpid())]
            or nspid(proc / str(pid)) != [str(pid)]
        ):
            raise OSError("host user manager is outside the visible PID namespace")

    # hidepid can conceal even same-user, non-dumpable processes. A matching
    # namespace alone does not prove this procfs mount exposes all its PIDs.
    device = proc.stat().st_dev
    proc_device = f"{os.major(device)}:{os.minor(device)}"
    visible_mount = False
    for mount in (proc / "self/mountinfo").read_text().splitlines():
        location, filesystem = mount.split(" - ", 1)
        fields, details = location.split(), filesystem.split()
        if fields[4].startswith("/proc/") and fields[4].split("/")[2].isdigit():
            raise OSError("procfs contains a masked process mount")
        if fields[4] != "/proc" or fields[2] != proc_device:
            continue
        options = details[2].split(",")
        if (
            fields[3] != "/"
            or details[0] != "proc"
            or any(
                option.startswith("hidepid=")
                and option not in ("hidepid=0", "hidepid=off")
                for option in options
            )
        ):
            raise OSError("procfs process visibility is restricted")
        visible_mount = True
    if not visible_mount:
        raise OSError("cannot verify the procfs mount")

    binaries: set[Path] = set()
    for process in proc.iterdir():
        if not process.name.isdecimal():
            continue
        try:
            binaries.add((process / "exe").readlink())
        except FileNotFoundError:
            # Exited processes, zombies and kernel threads have no executable.
            continue
        except PermissionError:
            try:
                status = (process / "status").read_text().splitlines()
            except FileNotFoundError:
                continue
            owners = next(
                (line.split()[1:] for line in status if line.startswith("Uid:")), ()
            )
            if not owners:
                raise OSError(f"cannot determine executable owner: {process}")
            name = next(
                (
                    line.removeprefix("Name:").strip()
                    for line in status
                    if line.startswith("Name:")
                ),
                None,
            )
            # A non-dumpable same-user process hides its executable; one named
            # like a shipped executable could be an older installed TUI.
            if str(os.getuid()) not in owners or name not in (shipped | {None}):
                continue
            raise
    return binaries


def prune_distributions(distributions: Path, previous: str) -> None:
    distributions = distributions.resolve(strict=True)
    # Process names keep at most TASK_COMM_LEN - 1 bytes.
    shipped = {STAGING_LAUNCHER[:15]} | {
        executable.name[:15]
        for bundle in distributions.iterdir()
        if (bundle / "bin").is_dir()
        for executable in (bundle / "bin").iterdir()
    }
    try:
        binaries = host_live_binaries(shipped)
    except OSError as error:
        print(f"skipping bundle pruning: {error}", file=sys.stderr)
        return
    current = (distributions / "current").readlink().name
    for candidate in distributions.iterdir():
        if (
            candidate.is_symlink()
            or not candidate.is_dir()
            or candidate.name in (current, previous)
            or not (candidate / "distribution").is_file()
            or any(candidate / "bin" in binary.parents for binary in binaries)
        ):
            continue
        # A live older TUI may still launch sibling helpers from its bundle.
        shutil.rmtree(candidate)


def xdg(name: str, fallback: str) -> Path:
    configured = Path(os.environ.get(name, ""))
    return configured if configured.is_absolute() else Path.home() / fallback


def systemctl(*arguments: str) -> None:
    subprocess.run(["systemctl", "--user", *arguments], check=True)


def unit_path(path: Path) -> str:
    # Unit values are not shell syntax; protect specifiers and ExecStart expansion.
    value = str(path).replace("%", "%%")
    value = value.replace("\\", "\\\\").replace('"', '\\"')
    return '"' + value.replace("\n", "\\n").replace("\r", "\\r") + '"'


def write_unit(unit_dir: Path, name: str, contents: str) -> None:
    with tempfile.NamedTemporaryFile(mode="w", dir=unit_dir, delete=False) as output:
        temporary = Path(output.name)
        try:
            output.write(contents)
            output.flush()
            os.fsync(output.fileno())
            temporary.replace(unit_dir / name)
        finally:
            temporary.unlink(missing_ok=True)


def launcher_marker(channel: str) -> bytes:
    label = "launcher" if channel == "production" else f"{channel} launcher"
    return f"# codex-1337 {label}\n".encode()


def launcher_contents(distributions: Path, channel: str) -> str:
    command = shlex.quote(str(distributions / "current/bin/codex"))
    marker = launcher_marker(channel).decode()
    # Intercept before any ordinary client, provider or daemon sees a request.
    # Staging never opens a host login.
    gate = ""
    if channel == "production":
        gate = """\
for arg do
    [ "$arg" = --enclave ] || continue
    if [ "$#" -ne 1 ]; then
        echo 'Use codex --enclave alone. Enter your prompt after signing in.' >&2
        exit 64
    fi
    if [ ! -x /usr/local/libexec/codex-enclave/window.py ]; then
        echo 'Offline chat is not installed on this host. See docs/enclave.md.' >&2
        exit 69
    fi
    exec /usr/local/libexec/codex-enclave/window.py
    exit 69
done
"""
    return f'#!/bin/sh\n{marker}{gate}exec {command} "$@"\n'


def check_launcher_ownership(distributions: Path, launcher: Path, channel: str) -> None:
    if not distributions.is_absolute() or not launcher.is_absolute():
        raise ValueError("launcher and distributions paths must be absolute")
    if launcher.is_symlink():
        if launcher.readlink() != distributions / "current/bin/codex":
            raise FileExistsError(
                f"refusing to replace an unowned launcher: {launcher}"
            )
    elif launcher.exists():
        with launcher.open("rb") as existing:
            existing.readline()
            if existing.readline() != launcher_marker(channel):
                raise FileExistsError(
                    f"refusing to replace an unowned launcher: {launcher}"
                )


def install_launcher(distributions: Path, launcher: Path, channel: str) -> None:
    check_launcher_ownership(distributions, launcher, channel)
    contents = launcher_contents(distributions, channel)
    with tempfile.NamedTemporaryFile(
        mode="w", dir=launcher.parent, delete=False
    ) as output:
        temporary = Path(output.name)
        try:
            output.write(contents)
            output.flush()
            os.fsync(output.fileno())
            temporary.chmod(0o755)
            temporary.replace(launcher)
        finally:
            temporary.unlink(missing_ok=True)


def integrate_staging(action: str, install_root: Path) -> None:
    """A trial daemon beside production: its own launcher and unit, nothing else."""
    unit_dir = xdg("XDG_CONFIG_HOME", ".config") / "systemd/user"
    distributions = (
        xdg("XDG_DATA_HOME", ".local/share") / "codex-1337/staging/distributions"
    )
    launcher = install_root / "bin" / STAGING_LAUNCHER
    if action == "uninstall-staging":
        if (unit_dir / STAGING_UNIT).exists():
            systemctl("disable", "--now", STAGING_UNIT)
            (unit_dir / STAGING_UNIT).unlink()
            systemctl("daemon-reload")
        check_launcher_ownership(distributions, launcher, "staging")
        launcher.unlink(missing_ok=True)
        return
    install_launcher(distributions, launcher, "staging")
    unit_dir.mkdir(parents=True, exist_ok=True)
    template = (Path(__file__).parent / "systemd" / STAGING_UNIT).read_text()
    contents = template.replace(
        "@CODEX@", unit_path(distributions / "current/bin/codex")
    ).replace("@HEADLESS@", unit_path(distributions / "current/libexec/codex-headless"))
    write_unit(unit_dir, STAGING_UNIT, contents)
    systemctl("daemon-reload")
    systemctl("enable", STAGING_UNIT)
    # A trial build replaces its predecessor at once; staging turns may be cut short.
    systemctl("restart", STAGING_UNIT)


def install_clipboard_keeper(install_root: Path) -> None:
    """Install separately: ordinary Codex installs never enable clipboard ownership."""
    keeper = install_root / "libexec/codex-clipboard-keeper"
    keeper.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(__file__).parent / "clipboard-keeper", keeper)
    keeper.chmod(0o755)
    unit_dir = xdg("XDG_CONFIG_HOME", ".config") / "systemd/user"
    unit_dir.mkdir(parents=True, exist_ok=True)
    unit = "codex-clipboard-keeper.service"
    template = (Path(__file__).parent / "systemd" / unit).read_text()
    write_unit(unit_dir, unit, template.replace("@KEEPER@", unit_path(keeper)))


def service_units(install_root: Path) -> dict[str, str]:
    templates = Path(__file__).parent / "systemd"
    bundles = xdg("XDG_DATA_HOME", ".local/share") / "codex-1337/distributions"
    return {
        name: (templates / name)
        .read_text()
        .replace("@CODEX@", unit_path(install_root / "bin/codex"))
        .replace("@CODEX_PATH@", str(install_root / "bin/codex").replace("%", "%%"))
        .replace("@HEADLESS@", unit_path(bundles / "current/libexec/codex-headless"))
        .replace(
            "@INTEGRATION@", unit_path(bundles / "current/libexec/local_integration.py")
        )
        .replace("@DISTRIBUTIONS@", unit_path(bundles))
        for name in UNITS
    }


def in_headless_domain() -> bool:
    return (Path("/run/user") / str(os.getuid()) / ".headless-exec").is_dir()


def integrate(action: str, install_root: Path) -> None:
    if not install_root.is_absolute() or any(c in str(install_root) for c in "\r\n"):
        raise ValueError("install_root must be absolute and contain no line breaks")
    unit_dir = xdg("XDG_CONFIG_HOME", ".config") / "systemd/user"
    data = xdg("XDG_DATA_HOME", ".local/share")
    if action in ("install", "check-service"):
        if in_headless_domain():
            # The active .path unit observes the launcher's atomic replacement.
            # Unit changes themselves need a real desktop administrator.
            for name, contents in service_units(install_root).items():
                path = unit_dir / name
                if not path.is_file() or path.read_text() != contents:
                    raise SystemExit(
                        "Service definition changed. Run scripts/install-local from the host."
                    )
            return
        if action == "check-service":
            return
    legacy_unit = unit_dir / "codex-wrangler.service"
    if legacy_unit.exists():
        systemctl("disable", "--now", legacy_unit.name)
        legacy_unit.unlink()
    (unit_dir / "codex-wrangler.service.d/90-local.conf").unlink(missing_ok=True)
    (data / "applications/codex-wrangler.desktop").unlink(missing_ok=True)
    legacy_binary = install_root / "bin/codex-wrangler"
    if legacy_binary.is_symlink() and legacy_binary.readlink() == (
        data / "codex-1337/distributions/current/bin/codex-wrangler"
    ):
        legacy_binary.unlink()

    if action == "uninstall":
        systemctl("disable", "--now", UNITS[2], UNITS[0])
        for name in UNITS:
            (unit_dir / name).unlink(missing_ok=True)
        systemctl("daemon-reload")
        return

    unit_dir.mkdir(parents=True, exist_ok=True)
    for name, contents in service_units(install_root).items():
        write_unit(unit_dir, name, contents)
    systemctl("daemon-reload")
    systemctl("enable", "--now", UNITS[0], UNITS[2])
    # Do not restart: adoption waits for idle without closing admission to new work.
    # Collection takes the publication lock once this installer exits.
    systemctl("start", "--no-block", UNITS[1])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "action",
        choices=(
            "install",
            "check-service",
            "collect-release",
            "install-launcher",
            "check-launcher-ownership",
            "uninstall",
            "install-staging",
            "uninstall-staging",
            "prune-distributions",
            "install-clipboard-keeper",
        ),
    )
    parser.add_argument("install_root", type=Path)
    parser.add_argument("launcher", nargs="?", type=Path)
    parser.add_argument("--previous", default="")
    args = parser.parse_args()
    if not args.install_root.is_absolute():
        parser.error("install_root must be absolute")
    if args.action == "collect-release":
        with (args.install_root / ".publish.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            previous = (args.install_root / ".previous").read_text().rstrip("\n")
            prune_distributions(args.install_root, previous)
    elif args.action == "prune-distributions":
        prune_distributions(args.install_root, args.previous)
    elif args.action in ("install-launcher", "check-launcher-ownership"):
        if args.launcher is None:
            parser.error("launcher action requires a destination")
        if args.action == "check-launcher-ownership":
            check_launcher_ownership(args.install_root, args.launcher, "production")
        else:
            install_launcher(args.install_root, args.launcher, "production")
    elif args.action == "install-clipboard-keeper":
        install_clipboard_keeper(args.install_root)
    elif args.action in ("install-staging", "uninstall-staging"):
        integrate_staging(args.action, args.install_root)
    else:
        integrate(args.action, args.install_root)
