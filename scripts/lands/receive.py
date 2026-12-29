"""Land-side half of an operator-initiated history transfer. No inference."""

import hashlib
import json
import os
import re
import shutil
import sqlite3
import sys
import time
from pathlib import Path
from uuid import UUID


def main(action: str, key: str, *args: str) -> None:
    os.umask(0o077)
    if not re.fullmatch("[0-9a-f]{32}", key):
        raise ValueError
    home = Path.home() / ".codex"
    spool = home / "tmp" / f"move-{key}"
    if action == "cleanup":
        shutil.rmtree(spool)
        return
    provider, thread, name, folder = args[:4]
    if (
        str(UUID(thread)) != thread
        or not name.strip()
        or not Path(folder)
        .resolve(strict=True)
        .is_relative_to(
            Path(os.environ.get("CODEX_LAND_WORKSPACE", Path.home() / "programming"))
        )
    ):
        raise ValueError
    if (
        json.loads(Path("/etc/codex-land-scope.json").read_bytes()).get(provider)
        is not True
    ):
        raise ValueError
    with sqlite3.connect(f"file:{home}/state_5.sqlite?mode=ro", uri=True) as db:
        if db.execute(
            "SELECT 1 FROM threads WHERE id=? OR name=? LIMIT 1", (thread, name)
        ).fetchone():
            raise ValueError
    for root in ("sessions", "archived_sessions"):
        if any((home / root).rglob(f"rollout-*-{thread}*.jsonl*")):
            raise ValueError
    if action == "prepare":
        spool.mkdir(mode=0o700, parents=True, exist_ok=False)
        return
    if action != "publish":
        raise ValueError
    count, expected = args[4:]
    digest = hashlib.sha256()
    staged = spool / "checked"
    with staged.open("xb") as dest:
        for i in range(int(count)):
            chunk = (spool / str(i)).read_bytes()
            digest.update(chunk)
            dest.write(chunk)
        dest.flush()
        os.fsync(dest.fileno())
    if digest.hexdigest() != expected:
        raise ValueError
    stamp = time.strftime("%Y-%m-%dT%H-%M-%S", time.gmtime())
    directory = home / "sessions" / stamp[:10].replace("-", "/")
    directory.mkdir(parents=True, exist_ok=True)
    os.link(staged, directory / f"rollout-{stamp}-{thread}.jsonl.zst")
    fd = os.open(directory, os.O_DIRECTORY | os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


if __name__ == "__main__":
    main(*sys.argv[1:])
