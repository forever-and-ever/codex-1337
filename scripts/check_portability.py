"""Check additions to the upstream release without printing matched text."""

import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOMES = {"alice", "dev-user", "example", "guest", "me", "probe", "test", "user"}
PRESETS = {"name", "example", "example-preset", "never-saved", "research"}


def suspect(line: str, *, prose: bool) -> str | None:
    for login in re.findall(r"/(?:home|Users)/([\w.-]+)", line):
        if login not in HOMES:
            return "use a synthetic home directory"
    if re.search(r"(?<![\w.])/data/[\w.-]+/", line):
        return "use a configurable data directory"
    for preset in re.findall(r"@preset/([\w.-]+)", line):
        if preset not in PRESETS:
            return "use @preset/example"
    if prose and re.search(
        r"\b01[\da-f]{6}-[\da-f]{4}-7[\da-f]{3}-"
        r"|\b(?:thread|session|conversation)\s+01[\da-f]{6}\b",
        line,
        re.IGNORECASE,
    ):
        return "describe the evidence without a session identifier"
    return None


def main() -> int:
    with (ROOT / "codex-rs/Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    baseline = f"refs/tags/rust-v{version}"
    command = [
        "git",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "-U0",
        baseline,
        "--",
        ".",
    ]
    failed = False
    with subprocess.Popen(
        command, cwd=ROOT, stdout=subprocess.PIPE, text=True, errors="replace"
    ) as diff:
        assert diff.stdout is not None
        path, number = "", 0
        for line in diff.stdout:
            if line.startswith("diff --git "):
                number = 0
            elif not number and line.startswith("+++ "):
                path = line[4:].strip().removeprefix("b/")
            elif match := re.match(r"@@ -[\d,]+ \+(\d+)", line):
                number = int(match[1])
            elif number and line.startswith("+"):
                if reason := suspect(line[1:], prose=path.endswith(".md")):
                    print(f"{path}:{number}: {reason}", file=sys.stderr)
                    failed = True
                number += 1
    return diff.returncode or int(failed)


if __name__ == "__main__":
    sys.exit(main())
