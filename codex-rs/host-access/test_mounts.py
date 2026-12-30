"""Exercise the shipping Host builder across mount changes, without host mounts."""

import json
import os
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

BUILDER = Path(__file__).with_name("src").joinpath("view.py").read_text()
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
    with start("inspect") as probe:
        out, _ = probe.communicate(json.dumps([[str(tree)], [], []]), timeout=10)
        assert probe.returncode == 0
        (binding,) = json.loads(out)
    entry = {
        "alias": "tree",
        "binding": binding,
        "write": True,
        "cuts": sorted(set(original + binding["cuts"])),
    }
    plan = {
        "entries": [entry],
        "protected": [],
        "startup": [],
        "scratch": str(root / "scratch"),
        "stage": str(root / "stage"),
    }
    proc = stack.enter_context(start("prepare"))
    assert proc.stdin and proc.stdout
    proc.stdin.write(json.dumps(plan) + "\n")
    proc.stdin.flush()
    assert proc.stdout.readline() == "ready\n"
    return proc


def check(proc: subprocess.Popen, expected: str) -> None:
    packet = {"action": "exec", "command": COMMAND}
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
