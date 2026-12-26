#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Build a private, reviewable installation directory without administrator privileges."""

import argparse
import hashlib
import json
import os
import re
import shutil
import tomllib
from dataclasses import asdict
from pathlib import Path

from login import fingerprint
from release import CLIENTS, SCRIPTS, digest, enroll
from settings import Settings
from unlock import LAYOUT

SOURCE = Path(__file__).resolve().parent


def stage(profile: Path, client: Path, destination: Path) -> None:
    raw = tomllib.loads(profile.read_text())
    settings = Settings.parse(raw["chat"])
    client = client.resolve(strict=True)
    identity = []
    names = set()
    for volume in raw["weights"]:
        path = Path(volume["path"])
        if (
            not path.is_absolute()
            or not re.fullmatch(r"[\w.-]+\.gguf", path.name)
            or path.name in names
        ):
            raise ValueError("Expected distinct, absolute GGUF paths")
        names.add(path.name)
        print(f"Checking {path.name}", flush=True)
        with path.open("rb") as data:
            stamp = fingerprint(os.fstat(data.fileno()))
            if (
                hashlib.file_digest(data, "sha256").hexdigest() != volume["sha256"]
                or fingerprint(os.fstat(data.fileno())) != stamp
                or fingerprint(path.lstat()) != stamp
            ):
                raise ValueError("Unreviewed or changing model")
        identity.append((str(path), stamp))
    if not identity:
        raise ValueError("Expected at least one model file")

    destination.mkdir(mode=0o700)
    for script in SCRIPTS:
        shutil.copyfile(SOURCE / script, destination / script)
    for key, name in (("server", "llama-server"), ("template", "chat.jinja")):
        asset = raw[key]
        target = destination / name
        shutil.copyfile(asset["path"], target)
        if digest(target) != asset["sha256"]:
            raise ValueError(f"Review changed {key}")
    for name in CLIENTS:
        source = client if name == "codex" else client.with_name(name)
        shutil.copyfile(source, destination / name)
    if "updates" in raw:
        enroll(raw["updates"], client, destination)
    (destination / "settings.json").write_text(json.dumps(asdict(settings)))
    (destination / "volumes.json").write_text(json.dumps(identity))

    (destination / "layout").write_bytes(LAYOUT)
    files = {}
    for path in sorted(destination.iterdir()):
        files[path.name] = digest(path)
        path.chmod(
            0o555
            if path.name in (*CLIENTS, "llama-server", "login.py", "window.py")
            else 0o444
        )
    manifest = destination / "manifest.json"
    manifest.write_text(json.dumps(files, indent=2) + "\n")
    print(f"Review {manifest} before installing. SHA-256: {digest(manifest)}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    parser.add_argument("codex", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if not os.getuid() or os.getuid() != os.geteuid():
        parser.error("Prepare the bundle as the ordinary desktop user")
    os.umask(0o077)
    stage(args.profile, args.codex, args.output)


if __name__ == "__main__":
    main()
