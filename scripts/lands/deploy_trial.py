"""Exercise both ends of a deployment in an empty desktop with a recording manager."""

import hashlib
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
HOME = Path("/home/alice")
SOCKET = "/run/codex-land-install"
BROKER = "/opt/deploy.py"

APPROVER = r"""
import sys, subprocess
from pathlib import Path
assert sys.argv[1] == "request-review"
text = sys.stdin.read()
assert "ExecStart=" not in " ".join(sys.argv)
assert text.startswith("Desktop deployment · ")
with open("reviews","a") as out: print(text,file=out)
if Path("decline").exists():
    sys.exit(1)
if Path("change").exists():
    (Path(sys.argv[6])/"bin/demo").write_text("unexpected")
if Path("edit").exists():
    Path(".local/bin/demo").write_text("manual edit")
sys.exit(subprocess.run(sys.argv[2:]).returncode)
"""

MANAGER = r"""#!/usr/bin/python3 -ISB
import sys
from pathlib import Path
assert sys.argv[1:3]==["--user","--no-pager"]
args=sys.argv[3:]
if args[0]=="show":
    if "--property=UnitPath" in args:
        print(Path.cwd()/".config/systemd/user","/usr/lib/systemd/user")
    elif "--property=DropInPaths" in args:
        print("")
    else:
        path=Path.cwd()/".config/systemd/user"/args[1]
        print(path if "--property=FragmentPath" in args else ("loaded" if path.exists() else "not-found"))
else:
    with open("actions","a") as out: print(" ".join(args),file=out)
    if args[0]=="restart" and Path("fail").exists():sys.exit(1)
"""


def launch() -> None:
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        manager = root / "systemctl"
        manager.write_text(MANAGER)
        manager.chmod(0o755)
        passwd = root / "passwd"
        passwd.write_text("root:x:0:0::/root:/bin/sh\n")
        subprocess.run(
            [
                "bwrap",
                "--unshare-all",
                "--die-with-parent",
                "--clearenv",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib",
                "/lib64",
                "--symlink",
                "usr/bin",
                "/bin",
                "--ro-bind",
                manager,
                "/usr/bin/systemctl",
                "--ro-bind",
                passwd,
                "/etc/passwd",
                "--ro-bind",
                HERE / "deploy.py",
                BROKER,
                "--ro-bind",
                HERE / "deploy.py",
                "/opt/land-deploy",
                "--ro-bind",
                HERE / "install.py",
                "/opt/install.py",
                "--ro-bind",
                __file__,
                "/opt/trial.py",
                "--dev",
                "/dev",
                "--dir",
                "/tmp",
                "--dir",
                "/var",
                "--dir",
                "/run",
                "--dir",
                HOME,
                "--chdir",
                HOME,
                "--setenv",
                "HOME",
                HOME,
                "--setenv",
                "PATH",
                "/usr/bin",
                "--setenv",
                "LANG",
                "C.UTF-8",
                "--",
                "/usr/bin/python3",
                "-ISB",
                "/opt/trial.py",
                "inside",
            ],
            check=True,
        )


def exercise(
    *args: str, land: str = "test", success: bool = True, channel: bool = False
) -> str:
    with socket.socket(socket.AF_UNIX) as server:
        server.bind(SOCKET)
        server.listen(1)
        server.settimeout(5)
        with subprocess.Popen(
            ["/opt/land-deploy", *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        ) as client:
            connection, _ = server.accept()
            with connection:
                subprocess.run(
                    [
                        "/usr/bin/python3",
                        "-ISB",
                        BROKER,
                        "receive",
                        land,
                        "123",
                        *(["--releases"] if channel else []),
                    ],
                    stdin=connection.fileno(),
                    check=True,
                    timeout=15,
                )
            output, _ = client.communicate(timeout=10)
            assert (client.returncode == 0) == success, (args, output)
        Path(SOCKET).unlink()
    return output


def product() -> None:
    binary = Path("demo")
    target = Path(".local/bin/demo")
    binary.write_text("first")
    Path("decline").touch()
    exercise("demo", success=False)
    assert not target.exists()
    Path("decline").unlink()
    Path("change").touch()
    exercise("demo", success=False)
    assert not target.exists()
    Path("change").unlink()
    exercise("demo")
    binary.write_text("next")
    assert target.read_text() == "first"
    before = Path("reviews").stat().st_size
    exercise("demo", land="other", success=False)
    exercise("demo", "--name", "sh", success=False)
    assert before == Path("reviews").stat().st_size
    unit = Path("demo.service")
    unit.write_text(
        "[Service]\nExecStart=/usr/bin/true\n[Install]\nAlso=unrelated.service\n"
    )
    for dropin in ("service.d", "demo-.service.d", "demo-job.service.d"):
        inherited = Path(".config/systemd/user") / dropin
        inherited.mkdir(parents=True)
        child = Path("demo-job.service")
        child.write_bytes(unit.read_bytes())
        exercise("--unit", str(child), success=False)
        assert not (inherited.parent / child.name).exists()
        inherited.rmdir()
    exercise("demo", "--unit", str(unit), "--enable-now")
    assert "│ ExecStart=/usr/bin/true" in Path("reviews").read_text()
    assert target.read_text() == "next"
    assert Path("actions").read_text().splitlines() == [
        "daemon-reload",
        "add-wants default.target demo.service",
        "start demo.service",
        "is-active demo.service",
    ]
    exercise("--unit", str(unit), "--restart", land="other", success=False)
    Path("fail").touch()
    result = exercise("--unit", str(unit), "--restart", success=False)
    assert "Installed, but" in result and Path("actions").read_text().endswith(
        "restart demo.service\n"
    )
    Path("edit").touch()
    exercise("demo", success=False)
    assert target.read_text() == "manual edit"
    Path("edit").unlink()
    exercise("demo", success=False)
    assert target.read_text() == "manual edit"
    import runpy

    app = runpy.run_path(BROKER)
    # Simulate a desktop edit after the final plan, and process death
    # after publication but before retiring the transaction.
    source = Path("incoming/bin/fixture")
    source.parent.mkdir(parents=True)
    fixture = source.parent.parent.parent / ".local/bin/fixture"
    source.write_text("one")
    app["inspect"](source, "test", app["Action"].INSTALL)

    def stage():
        app["PENDING"].mkdir()
        app["inspect"](source, "test", app["Action"].INSTALL).install()

    stage()
    app["retire_products"]()
    source.write_text("two")
    stage()
    assert fixture.read_text() == "two"
    app["recover_products"]()
    assert fixture.read_text() == "one"
    source.write_text("interrupted")
    stage()
    pending = app["PENDING"]
    fixture.rename(pending / "bin.withdrawn")
    app["recover_products"]()
    assert fixture.read_text() == "one"
    source.write_text("three")
    prepared = app["inspect"](source, "test", app["Action"].INSTALL)
    fixture.write_text("desktop")
    try:
        app["Products"](app["Action"].INSTALL, (prepared,)).apply()
    except ValueError:
        pass
    else:
        raise AssertionError("intervening desktop edit accepted")
    assert fixture.read_text() == "desktop" and not pending.exists()
    fresh = source.with_name("fresh")
    fresh.write_text("install")
    pending.mkdir()
    app["inspect"](fresh, "test", app["Action"].INSTALL).install()
    fixture.with_name("fresh").unlink()
    withdrawn = pending / "bin.withdrawn"
    withdrawn.write_text("another desktop edit")
    try:
        app["recover_products"]()
    except ValueError:
        pass
    else:
        raise AssertionError("foreign withdrawal discarded on recovery")
    assert withdrawn.read_text() == "another desktop edit"
    withdrawn.unlink()
    app["recover_products"]()
    print(
        "Products: approval, competing edits, recovery, inherited overrides and lifecycle passed."
    )


def channel() -> None:
    import runpy

    data = runpy.run_path(BROKER)
    switch = Path("/var/lib/codex-lands/channels/production/switch")
    switch.mkdir(parents=True)
    bundle = Path("bundle")
    args = ("--codex", "production", "--reviews", "report", "bundle")
    commit = "d" * 40
    for key in data["BUNDLE"]:
        path = bundle / key
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_text("test")
    (bundle / "distribution").write_text(
        f"codex_version=1.2.3\nsource_commit={commit}\ntui_revision=1\n"
    )

    def checksum() -> str:
        manifest = bundle / "SHA256SUMS"
        manifest.write_text(
            "".join(
                f"{hashlib.sha256((bundle / key).read_bytes()).hexdigest()}  {key}\n"
                for key in sorted(data["BUNDLE"] - {"SHA256SUMS"})
            )
        )
        return hashlib.sha256(manifest.read_bytes()).hexdigest()

    first = checksum()

    def report(build: str) -> None:
        Path("report").write_text(
            f"production {commit} {build}\nAstra PASS 00000000-0000-0000-0000-000000000001\nDeepSeek PASS 00000000-0000-0000-0000-000000000002\n"
        )

    report(first)
    Path("report").write_text(
        Path("report").read_text().replace("000000000002", "000000000001")
    )
    exercise(*args, channel=True, success=False)
    assert not (switch / "current").is_symlink()
    report(first)
    exercise(*args, channel=True)
    current = switch / "current"
    assert current.resolve().name == first
    (bundle / "bin/codex-land-server").write_text("second")
    exercise(*args, channel=True, success=False)
    second = checksum()
    exercise(*args, channel=True, success=False)
    assert current.resolve().name == first
    report(second)
    exercise(*args, channel=True)
    assert current.resolve().name == second
    assert (current / "libexec/releases/current/backend").read_text() == "second"
    subprocess.run(
        ["/usr/bin/python3", "-ISB", BROKER, "rollback", "production"], check=True
    )
    assert current.resolve().name == first
    # A crash preparing a third selection must leave the active rollback pair usable.
    (switch / ("before-" + "e" * 64)).symlink_to("../" + first)
    data["rollback"](data["Action"].PRODUCTION)
    assert current.resolve().name == second
    linked = current / "distribution"
    copy = Path("same-content")
    linked.rename(copy)
    linked.symlink_to(copy.absolute())
    try:
        data["verify_release"](current.resolve(), second)
    except ValueError:
        pass
    else:
        raise AssertionError("release followed a linked manifest")
    copy.rename(linked)
    target = current / "libexec/releases/current/backend"
    target.unlink()
    target.write_text("foreign")
    data["rollback"](data["Action"].PRODUCTION)
    try:
        data["rollback"](data["Action"].PRODUCTION)
    except ValueError:
        pass
    else:
        raise AssertionError("unexpected worker alias accepted")
    assert current.resolve().name == first
    print(
        "Release: channel, review binding, worker payload and interrupted rollback passed."
    )


def inside() -> None:
    assert Path.cwd() == HOME and Path(__file__) == Path("/opt/trial.py")
    bridge = Path(".codex/skills/ask-for-sudo/scripts/approval.py")
    bridge.parent.mkdir(parents=True)
    bridge.write_text(APPROVER)
    local, remote = socket.socketpair()
    with local, remote:
        remote.sendall(b"\0install\nbin/demo 1\n\nx")
        result = subprocess.run(
            [
                "/usr/bin/python3",
                "-ISB",
                "/opt/install.py",
                "serve",
                "test",
                "root",
                "0" * 24,
            ],
            stdin=local.fileno(),
            check=False,
            capture_output=True,
        )
        assert result.returncode != 0 and b"Wrong peer" in result.stderr
    local, remote = socket.socketpair()
    with local, remote:
        remote.sendall(b"\0production\n")
        result = subprocess.run(
            ["/usr/bin/python3", "-ISB", BROKER, "receive", "test", "123"],
            stdin=local.fileno(),
            check=False,
            capture_output=True,
        )
        assert result.returncode != 0 and b"cannot propose" in result.stderr
    local, remote = socket.socketpair()
    with local, remote:
        remote.sendall(b"\0install\nbin/../demo 1\n\nx")
        result = subprocess.run(
            ["/usr/bin/python3", "-ISB", BROKER, "receive", "test", "123"],
            stdin=local.fileno(),
            check=False,
            capture_output=True,
        )
        assert result.returncode != 0 and b"not a path" in result.stderr
    product()
    channel()


if __name__ == "__main__":
    if sys.argv[1:] == ["inside"]:
        inside()
    else:
        launch()
