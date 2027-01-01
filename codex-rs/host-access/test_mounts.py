"""Exercise the shipping Host builder across mount changes, without host mounts."""

import json
import os
import shlex
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

SOURCE = Path(__file__).with_name("src")
BUILDER = (SOURCE / "objects.py").read_text() + (SOURCE / "view.py").read_text()
COMMAND = """set -e
cat /files/tree/ordinary
cat /files/tree/file
ls -1 /files/tree/sub
test ! -d /proc
"""


def start(mode: str) -> subprocess.Popen:
    return subprocess.Popen(
        ["/usr/bin/python3", "-ISB", "-c", BUILDER, mode],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )


def seal(stack: ExitStack, root: Path, original: list[str]) -> subprocess.Popen:
    tree = root / "tree"
    scope = {"kind": "batch", "protected": [], "startup": []}
    (entry,) = inspect_paths(scope, {tree: True})
    entry.update(
        key="tree", target="/files/tree", cuts=sorted(set(original + entry["cuts"]))
    )
    return project(stack, root, scope, [entry])


def inspect_paths(scope: dict, paths: dict[Path, bool]) -> list[dict]:
    with start("inspect") as probe:
        out, _ = probe.communicate(
            json.dumps([list(map(str, paths)), scope]), timeout=10
        )
        assert probe.returncode == 0
    return [
        {
            "key": str(path),
            "target": f"/files{path}",
            "binding": binding,
            "write": write,
            "cuts": binding["cuts"],
        }
        for (path, write), binding in zip(paths.items(), json.loads(out), strict=True)
    ]


def project(
    stack: ExitStack, root: Path, scope: dict, entries: list[dict]
) -> subprocess.Popen:
    plan = {
        "entries": entries,
        "scope": scope,
        "scratch": str(root / "scratch"),
        "stage": str(root / "stage"),
    }
    proc = stack.enter_context(start("prepare"))
    assert proc.stdin and proc.stdout
    proc.stdin.write(json.dumps(plan) + "\n")
    proc.stdin.flush()
    assert proc.stdout.readline() == "ready\n"
    return proc


def check(proc: subprocess.Popen, expected: str, command: str = COMMAND) -> None:
    packet = {"action": "exec", "command": command}
    output, _ = proc.communicate(json.dumps(packet) + "\n", timeout=10)
    assert proc.returncode == 0 and output == expected, (proc.returncode, output)


def exercise(root: Path) -> None:
    assert os.getuid() == 0 and os.readlink("/proc/self/ns/mnt") != sys.argv[2]
    tree = root / "tree"
    for folder in [
        tree,
        tree / "sub",
        root / "other",
        root / "scratch",
        root / "stage",
    ]:
        folder.mkdir()
    (tree / "file").write_text("file\n")
    (tree / "sub/ordinary").touch()
    (tree / "ordinary").write_text("first\n")
    (root / "other/mounted").touch()
    (root / "other/unselected").touch()
    (root / "new").write_text("new\n")
    with ExitStack() as stack:
        running = seal(stack, root, [])
        (tree / "ordinary").write_text("second\n")
        with ExitStack() as mounts:
            for source, target in [
                (root / "other", tree / "sub"),
                (root / "new", tree / "file"),
            ]:
                subprocess.run(["/usr/bin/mount", "--bind", source, target], check=True)
                mounts.callback(subprocess.run, ["/usr/bin/umount", target], check=True)
            check(running, "second\nfile\nordinary\n")
            check(seal(stack, root, []), "second\n")

            # The controller and both temporary directories sit *beneath*
            # the requested tree, as for a grant of the filesystem root.
            profile = tree / "profile"
            (profile / "stage").mkdir(parents=True)
            (profile / "scratch").mkdir()
            (profile / "private").touch()
            scope = {"kind": "interactive", "profile": str(profile)}
            here = shlex.quote(f"/files{tree}")
            entries = inspect_paths(scope, {tree / "sub/mounted": True, tree: False})
            check(
                project(stack, profile, scope, entries),
                "second\n",
                f"""set -e
cd {here}
test ! -e profile/private
test ! -e sub/unselected
test -w sub/mounted
test ! -w ordinary
cat ordinary
cat file
""",
            )
            entries = inspect_paths(scope, {tree: True, tree / "sub": False})
            check(
                project(stack, profile, scope, entries),
                "second\n",
                f"""set -e
cd {here}
test ! -e profile/private
test -f sub/unselected
test ! -w sub/mounted
test -w ordinary
cat ordinary
""",
            )
        check(seal(stack, root, ["file", "sub"]), "second\n")
    assert (tree / "sub/ordinary").is_file()
    assert (tree / "file").read_text() == "file\n"


if __name__ == "__main__":
    if len(sys.argv) == 1:
        # The parent creates and removes the fixture outside the private namespace.
        with TemporaryDirectory() as directory:
            subprocess.run(
                [
                    "/usr/bin/unshare",
                    "--map-root-user",
                    "--mount",
                    "--propagation",
                    "private",
                    "--",
                    sys.executable,
                    "-ISB",
                    __file__,
                    directory,
                    os.readlink("/proc/self/ns/mnt"),
                ],
                check=True,
                timeout=60,
            )
    else:
        exercise(Path(sys.argv[1]).resolve(strict=True))
