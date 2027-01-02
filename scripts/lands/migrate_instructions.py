#!/usr/bin/python3 -ISB
"""Review an initial instruction publication locally. Never run as root."""

from __future__ import annotations

import argparse
import difflib
import fcntl
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path

LIMIT = 1024 * 1024


def check(ok: object, why: str) -> None:
    if not ok:
        raise ValueError(why)


def regular(path: Path) -> str:
    """A land may supply data, never links or programs for this session."""
    handle = os.open("/", os.O_DIRECTORY)
    try:
        for part in path.absolute().parts[1:-1]:
            child = os.open(part, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=handle)
            os.close(handle)
            handle = child
        source = os.open(
            path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=handle
        )
    finally:
        os.close(handle)
    with os.fdopen(source, "rb") as file:
        meta = os.fstat(source)
        check(stat.S_ISREG(meta.st_mode) and meta.st_size <= LIMIT, f"Check {path}")
        data = file.read(LIMIT + 1)
        check(len(data) <= LIMIT, f"Too large: {path}")
        return data.decode()


def optional(path: Path) -> str:
    try:
        return regular(path)
    except FileNotFoundError:
        return ""


def agents(home: Path) -> str:
    return (
        optional(home / "AGENTS.override.md").strip()
        or optional(home / "AGENTS.md").strip()
    )


def display(text: str) -> None:
    # A terminal is an interpreter. Render control characters as text.
    print("".join(c if c.isprintable() or c == "\n" else ascii(c)[1:-1] for c in text))


def diff(before: str, after: str, source: str, target: str) -> None:
    if before != after:
        display(
            "\n".join(
                difflib.unified_diff(
                    before.splitlines(), after.splitlines(), source, target, lineterm=""
                )
            )
        )


def sections(text: str) -> list[str]:
    return [
        section.strip()
        for section in re.split(r"(?m)(?=^## )", text)
        if section.strip()
    ]


@dataclass(frozen=True)
class Plan:
    before: str
    addition: str
    documents: dict[str, str]
    environments: dict[str, str]

    def install(self, config: Path) -> None:
        settings = config / "settings"
        access = config / "access"
        check(
            all(p.resolve(strict=True) == p for p in (settings, access)),
            "Check configuration paths.",
        )
        lock = os.open(settings, os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            choices = settings / "lands.toml"
            check(regular(choices) == self.before, "Selections changed. Preview again.")
            with tempfile.TemporaryDirectory(dir=access) as scratch:
                stage = Path(scratch)
                for name, files in (
                    ("instructions", self.documents),
                    ("environments", self.environments),
                ):
                    folder = stage / name
                    folder.mkdir()
                    for key, body in files.items():
                        (folder / f"{key}.md").write_text(body.rstrip() + "\n")
                targets = [access / name for name in ("instructions", "environments")]
                check(
                    not any(p.exists() or p.is_symlink() for p in targets),
                    "Instruction library already exists.",
                )
                with tempfile.TemporaryDirectory(dir=settings) as edit:
                    new = Path(edit) / "lands.toml"
                    new.write_text(self.before + self.addition)
                    installed = []
                    try:
                        for target in targets:
                            (stage / target.name).rename(target)
                            installed.append(target)
                        check(
                            regular(choices) == self.before,
                            "Selections changed. Preview again.",
                        )
                        new.replace(choices)
                    except Exception:
                        for target in reversed(installed):
                            target.rename(stage / target.name)
                        raise
        finally:
            os.close(lock)


def backup_view(root: Path) -> bool:
    # An ID-mapped bind can have the same device as its parent.
    return (
        subprocess.run(
            ["/usr/bin/mountpoint", "-q", "--", root], check=False
        ).returncode
        == 0
        and stat.S_ISDIR(root.stat(follow_symlinks=False).st_mode)
        and bool(os.statvfs(root).f_flag & os.ST_RDONLY)
    )


def preview(
    home: Path, views: Path, reference: str, headings: str, skills: list[str]
) -> Plan:
    config = home / ".config/codex-lands"
    before = regular(config / "settings/lands.toml")
    settings = tomllib.loads(before)
    check("__instructions" not in settings, "Already configured. Use /lands.")
    library = config / "access/skills"
    available = sorted(
        p.name
        for p in library.iterdir()
        if re.fullmatch(r"[A-Za-z0-9_-]{1,64}", p.name)
        and not p.is_symlink()
        and (p / "SKILL.md").is_file()
        and not (p / "SKILL.md").is_symlink()
    )
    chosen = sorted(set(skills).intersection(available))
    display("Installed skills: " + ", ".join(available))
    if missing := sorted(set(skills).difference(chosen)):
        display("Not installed; skipping: " + ", ".join(missing))

    profiles = {}
    for route in json.loads(regular(config / "controller.json")):
        if route.get("address") != "local":
            continue
        label, key = route["label"], route["id"]
        check(
            re.fullmatch(r"[0-9a-f]{24}", key)
            and re.fullmatch(r"[a-zA-Z][a-zA-Z0-9-]{0,23}", label),
            "Invalid land identity.",
        )
        check(settings[label]["id"] == key, "Roster differs from lands.toml.")
        path = Path(route["directory"])
        check(
            path.is_relative_to("/home") and len(path.parts) >= 3,
            "Check land directory.",
        )
        user = path.parts[2]
        check(re.fullmatch(r"codex(?:-[a-z0-9]+)*", user), "Check land login.")
        root = views / user
        check(
            views != Path("/srv/lands") or backup_view(root),
            f"Missing backup view: {root}",
        )
        profile = root / ".codex"
        profiles[label.lower()] = (
            key,
            agents(profile),
            optional(profile / "model-instructions.md").strip(),
        )

    check(reference.lower() in profiles, "Reference land not found.")
    # Neither land text nor the comparison can select desktop sections.
    desktop = home / ".codex"
    original = agents(desktop)
    requested = {f"## {s.strip()}" for s in headings.split("|") if s.strip()}
    shared_headings = requested.intersection(
        s.splitlines()[0] for s in sections(original)
    )
    if omitted := requested - shared_headings:
        display("No desktop section: " + ", ".join(sorted(omitted)))

    def shared(section: str) -> bool:
        return section.splitlines()[0] in shared_headings

    doctrine = "\n\n".join(section for section in sections(original) if shared(section))
    check(doctrine, "No shared desktop sections found.")
    documents = {"doctrine": doctrine}
    display("\nShared desktop doctrine (including future lands):\n" + doctrine)
    display(
        "\nDesktop sections NOT shared:\n"
        + "\n".join(
            section.splitlines()[0]
            for section in sections(original)
            if not shared(section)
        )
    )
    base = profiles[reference.lower()][1]
    diff(
        "\n\n".join(s for s in sections(base) if shared(s)),
        doctrine,
        reference,
        "desktop",
    )
    display(
        "\nA paragraph referring to a $skill is included only where the skill is enabled."
    )
    model = optional(desktop / "model-instructions.md").strip()
    if model:
        documents["model-instructions"] = model
        display("\nDesktop coding prompt (selected lands only):\n" + model)
    environments = {}
    addition = '\n[__instructions]\ndefaults = ["doctrine"]\n'
    for mode in ("host", "operator"):
        addition += f"\n[__instructions.{mode}]\nskills = {json.dumps(chosen)}\n"

    for label, (key, body, prior) in profiles.items():
        sections_here = sections(body)
        environment = "\n\n".join(s for s in sections_here if not shared(s))
        if environment:
            environments[key] = environment
            display(f"\n{label} only:\n{environment}")
        elif not body:
            display(f"\n{label}: no prior profile.")
        if label != reference.lower():
            diff(
                "\n\n".join(s for s in sections_here if shared(s)),
                doctrine,
                label,
                "desktop",
            )
        if prior:
            check(model, "Missing desktop model-instructions.md. No changes made.")
            diff(prior, model, f"{label} coding prompt", "desktop coding prompt")
            addition += f"\n[__instructions.lands.{key}]\nmodel-instructions = true\n"
    display("\nAppend to lands.toml:" + addition)
    check(len((before + addition).encode()) <= LIMIT, "Settings too large.")
    tomllib.loads(before + addition)
    return Plan(before, addition, documents, environments)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", help="land to compare with the desktop first")
    parser.add_argument(
        "headings", help="desktop section titles separated by | (omit ##)"
    )
    parser.add_argument(
        "skills", nargs="*", help="initial Host and Operator skill names"
    )
    parser.add_argument("--preview", action="store_true", help="print only")
    args = parser.parse_args()
    check(os.getuid() != 0, "Run as the desktop user, not root.")
    os.umask(0o077)
    home = Path.home()
    plan = preview(home, Path("/srv/lands"), args.reference, args.headings, args.skills)
    if not args.preview and sys.stdin.isatty() and sys.stdout.isatty():
        print(
            "Enabled providers may receive these instructions. Original profiles stay intact."
        )
        if input("Type publish to install this snapshot: ") == "publish":
            plan.install(home / ".config/codex-lands")
            print("Installed. The next grant publication distributes the instructions.")
            return
    print("Preview only. No changes.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, EOFError) as exc:
        sys.exit(f"Not installed: {exc}")
