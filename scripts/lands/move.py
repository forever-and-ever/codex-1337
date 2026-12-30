"""Import a named conversation's visible lineage. Keep the offline source intact."""

from __future__ import annotations

import argparse
import base64
import fcntl
import hashlib
import json
import os
import re
import sqlite3
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import TYPE_CHECKING, Any
from uuid import UUID, uuid4

from compression import zstd

if TYPE_CHECKING:
    from websockets.sync.connection import Connection

FILES = re.compile(
    r"rollout-([\dT-]{19})-([a-f0-9-]{36})(?:_([a-f0-9-]{36}))?\.jsonl(?:\.zst)?"
)
PROVIDERS = {
    "openai": "chatgpt",
    "openrouter": "openrouter",
    "claude_subscription": "claude",
}
CHUNK = 3 * 1024 * 1024


def require(ok: object, reason: str) -> None:
    if not ok:
        raise ValueError(reason)


def select(home: Path, name: str) -> sqlite3.Row:
    path = home / "state_5.sqlite"
    with sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True) as db:
        db.row_factory = sqlite3.Row
        matches = db.execute(
            "SELECT id, name, rollout_path, model_provider, cwd, source FROM threads "
            "WHERE archived=0 AND (name=? OR id=?) LIMIT 2",
            (name, name),
        ).fetchall()
    require(matches, "No unarchived chat with that exact name.")
    require(len(matches) == 1, "Ambiguous name. Use the full thread ID instead.")
    row = matches[0]
    require(row["name"] and str(UUID(row["id"])) == row["id"], "Expected a named chat.")
    require(
        row["source"] in {"cli", "vscode", "exec"},
        "Choose a top-level chat, not a worker.",
    )
    require(row["model_provider"] in PROVIDERS, "Unsupported provider.")
    return row


@contextmanager
def idle(home: Path, thread: str) -> Iterator[None]:
    # Same order and filenames as rollout::WriterLockCoordinator. Holding the
    # shared coordination lock prevents a cleanup sweep from unlinking our lock.
    locks = home / "thread-writer-locks"
    locks.mkdir(exist_ok=True, mode=0o700)
    with (
        (locks / ".coordination.lock").open("a+b") as coordinator,
        (locks / f"{thread}.lock").open("a+b") as writer,
    ):
        fcntl.flock(coordinator, fcntl.LOCK_SH | fcntl.LOCK_NB)
        fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(
            os.path.samefile(writer.fileno(), writer.name), "Writer changed. Try again."
        )
        queue = home / "queue_1.sqlite"
        if queue.exists():
            with sqlite3.connect(f"{queue.as_uri()}?mode=ro", uri=True) as db:
                queued = db.execute(
                    "SELECT 1 FROM queued_items WHERE thread_id=? LIMIT 1", (thread,)
                ).fetchone()
                require(not queued, "Resolve pending input before importing this chat.")
        yield


def lineage(home: Path, row: sqlite3.Row) -> Iterator[dict[str, Any]]:
    index: dict[str, list[Path]] = {}
    for root in ("sessions", "archived_sessions"):
        for path in (home / root).rglob("rollout-*.jsonl*"):
            if matched := FILES.fullmatch(path.name):
                index.setdefault(matched[3] or matched[2], []).append(path)
    source = Path(row["rollout_path"])
    header = FILES.fullmatch(source.name)
    if not header or header[2] != row["id"]:
        raise ValueError("Unrecognized rollout path.")
    key = header[3] or header[2]
    seen = set()
    chain = []
    bound = None
    while True:
        require(
            key not in seen and len(index.get(key, [])) == 1,
            "Incomplete or ambiguous history chain.",
        )
        seen.add(key)
        path = index[key][0]
        require(
            path.resolve(strict=True) == path and path.is_file(),
            "Expected a regular rollout.",
        )
        if not chain:
            require(
                path.with_suffix("") == source or path == source,
                "Rollout changed during lookup.",
            )
        opener = zstd.open if path.suffix == ".zst" else open
        with opener(path, "rb") as stream:
            first = json.loads(stream.readline())
        require(first["type"] == "session_meta", "Missing session header.")
        meta = first["payload"]
        matched = FILES.fullmatch(path.name)
        require(
            matched and meta["id"] == matched[2] and not meta.get("attached_thread"),
            "Unsupported attached history.",
        )
        chain.append((path, bound, first))
        base = meta.get("history_base")
        if not base:
            break
        key = base["thread_id"]
        bound = (base["end_byte_offset"], base["end_ordinal_exclusive"])
        require(
            first.get("ordinal") == bound[1] and min(bound) > 0, "Bad branch boundary."
        )

    # The leaf owns discovery and account scope even when its entire prefix
    # came from an earlier physical rollout.
    yield chain[0][2]
    expected = 0
    for path, bound, first in reversed(chain):
        consumed = 0
        opener = zstd.open if path.suffix == ".zst" else open
        with opener(path, "rb") as stream:
            while not bound or consumed < bound[0]:
                raw = stream.readline()
                if not raw:
                    break
                require(raw.endswith(b"\n"), "Incomplete history record.")
                item = json.loads(raw)
                require(
                    item == first if not consumed else item["type"] != "session_meta",
                    "Unexpected session header.",
                )
                require(
                    item.get("ordinal", expected) == expected, "Noncontiguous history."
                )
                consumed += len(raw)
                expected += 1
                if item["type"] != "session_meta":
                    yield item
        require(
            not bound or (consumed, expected) == bound,
            "History prefix does not match its reference.",
        )


def export(
    home: Path, row: sqlite3.Row, cwd: str, path: Path, *, fork: UUID | None = None
) -> None:
    # An imported thread is independent. Model inputs and events are history,
    # not live grants, saved tool handles, or authoritative settings.
    history = lineage(home, row)
    header = next(history)["payload"]
    identity = str(fork) if fork else row["id"]
    owned = None
    after_checkpoint = False
    require(not fork or identity != row["id"], "The fork needs a new identity.")
    with zstd.open(path, "wb") as stream:
        ordinal = 0
        for item in history:
            kind = item["type"]
            if kind == "dynamic_tools_updated":
                continue
            if ordinal == 0:
                stamp = item["timestamp"]
                meta = {
                    "id": identity,
                    "session_id": identity,
                    "timestamp": stamp,
                    "cwd": cwd,
                    "originator": "codex",
                    "cli_version": header.get("cli_version", "unknown"),
                    **{
                        key: header[key]
                        for key in (
                            "account_scoped",
                            "creator_user_id",
                            "creator_account_id",
                        )
                        if key in header
                    },
                    "source": "cli",
                    "model_provider": row["model_provider"],
                    "history_mode": "paginated",
                }
                stream.write(
                    json.dumps(
                        {
                            "timestamp": stamp,
                            "ordinal": 0,
                            "type": "session_meta",
                            "payload": meta,
                        }
                    ).encode()
                    + b"\n"
                )
            ordinal += 1
            item["ordinal"] = ordinal
            body = item["payload"]
            if kind == "compacted":
                after_checkpoint = False
                # A checkpoint is also a cold-start image. Retain content and
                # counters, never a source tool registry or continuation.
                checkpoint = body.get("resume_metadata")
                body = item["payload"] = {
                    key: body[key]
                    for key in (
                        "message",
                        "replacement_history",
                        "replacement_history_metadata",
                        "window_number",
                        "first_window_id",
                        "previous_window_id",
                        "window_id",
                        "latest_token_usage_record",
                    )
                    if key in body
                }
                if checkpoint is not None:
                    body["resume_metadata"] = {
                        key: checkpoint[key]
                        for key in (
                            "transcript_messages",
                            "next_item_ordinal",
                            "rejected_audio_file_ids",
                            "observation_clock_floor_ms",
                        )
                        if key in checkpoint
                    }
            settings = (
                kind == "event_msg" and body.get("type") == "thread_settings_applied"
            )
            if settings or kind == "turn_context":
                context = body["thread_settings"] if settings else body
                if settings and fork:
                    # Resume reads only settings owned by this logical thread.
                    # Inherited settings never acquire ownership through copying.
                    require(
                        body.get("thread_id") != identity, "Conflicting fork identity."
                    )
                    if body.get("thread_id") == row["id"]:
                        body["thread_id"] = identity
                        owned = item
                        after_checkpoint = True
                # Keep model, effort and payer; do not transplant paths, grants,
                # reviewer choices or the source's executable prompt overrides.
                kept = {
                    "model",
                    "collaboration_mode",
                    "disabled_plugin_ids",
                }
                if settings:
                    kept.update(
                        (
                            "model_provider_id",
                            "account_id",
                            "openrouter_transport",
                            "service_tier",
                            "reasoning_effort",
                            "reasoning_summary",
                            "personality",
                        )
                    )
                else:
                    kept.update(("turn_id", "root_turn_id", "effort", "summary"))
                for key in context.keys() - kept:
                    del context[key]
                context.update(
                    cwd=cwd,
                    approval_policy="on-request",
                    approvals_reviewer="user",
                    permission_profile={
                        "type": "managed",
                        "network": "restricted",
                        "file_system": {
                            "type": "restricted",
                            "entries": [
                                {
                                    "path": {
                                        "type": "special",
                                        "value": {"kind": "root"},
                                    },
                                    "access": "read",
                                }
                            ],
                        },
                    },
                )
                if mode := context.get("collaboration_mode"):
                    mode["settings"].pop("developer_instructions", None)
            stream.write(
                json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode()
                + b"\n"
            )
        require(ordinal > 0, "Empty thread.")
        if fork:
            require(owned is not None, "No settings owned by the source thread.")
            current = owned["payload"]["thread_settings"]
            require(
                current.get("model_provider_id") == row["model_provider"]
                and current.get("account_id"),
                "No saved login for this thread and provider.",
            )
            if not after_checkpoint:
                # Paginated resume may load no events before the last checkpoint.
                owned["ordinal"] = ordinal + 1
                stream.write(json.dumps(owned, separators=(",", ":")).encode() + b"\n")


class Receiver:
    def __init__(self, client: Connection, directory: str) -> None:
        self.client = client
        self.directory = directory
        self.seq = 0
        self.ask(
            "initialize",
            clientInfo={"name": "codex-land-move", "version": "1"},
            capabilities={"experimentalApi": True},
        )
        self.client.send(json.dumps({"method": "initialized"}))

    def ask(self, method: str, **params: object) -> dict[str, Any]:
        self.seq += 1
        self.client.send(
            json.dumps({"id": self.seq, "method": method, "params": params})
        )
        while True:
            message = json.loads(self.client.recv(timeout=120))
            if message.get("id") == self.seq and "method" not in message:
                require(
                    "result" in message,
                    f"Destination rejected {method}. The offline original is untouched.",
                )
                return message["result"]

    def run(self, *args: str) -> None:
        result = self.ask(
            "command/exec",
            command=["/usr/bin/python3", "-ISB", "/opt/bin/receive.py", *args],
            cwd=self.directory,
            sandboxPolicy={"type": "dangerFullAccess"},
        )
        require(
            result["exitCode"] == 0,
            "Check the destination provider, folder, chat name and ID. Nothing was removed from the source.",
        )

    def import_chat(self, row: sqlite3.Row, cwd: str, archive: Path) -> None:
        identity = row["id"]
        name = row["name"]
        key = uuid4().hex
        provider = PROVIDERS[row["model_provider"]]
        self.run("prepare", key, provider, identity, name, cwd)
        try:
            digest = hashlib.sha256()
            inbox = Path(self.directory).parent / ".codex/tmp" / f"move-{key}"
            count = 0
            with archive.open("rb") as stream:
                while chunk := stream.read(CHUNK):
                    digest.update(chunk)
                    self.ask(
                        "fs/writeFile",
                        path=str(inbox / str(count)),
                        dataBase64=base64.b64encode(chunk).decode(),
                    )
                    count += 1
            self.run(
                "publish",
                key,
                provider,
                identity,
                name,
                cwd,
                str(count),
                digest.hexdigest(),
            )
            self.ask("thread/name/set", threadId=identity, name=name)
            thread = self.ask("thread/read", threadId=identity, includeTurns=False)[
                "thread"
            ]
            require(
                thread["id"] == identity and thread["name"] == name,
                "Destination name not confirmed.",
            )
        finally:
            self.run("cleanup", key)


def main() -> None:
    from websockets.sync.client import unix_connect

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("land")
    parser.add_argument(
        "--cd", help="Absolute destination project directory on the land"
    )
    args = parser.parse_args()
    os.umask(0o077)
    operator = Path.home()
    home = operator / ".codex"
    routes = json.loads((operator / ".config/codex-lands/controller.json").read_bytes())
    targets = [r for r in routes if r["label"] == args.land and r["address"] == "local"]
    require(
        len(targets) == 1 and re.fullmatch("[a-f0-9]{24}", targets[0]["id"]),
        "Choose a configured local land.",
    )
    target = targets[0]
    root = target["directory"]
    sock = f"/run/codex-lands/gate-{target['id']}.sock"
    row = select(home, args.name)
    with (
        idle(home, row["id"]),
        tempfile.TemporaryDirectory(dir=home, prefix=".transfer-") as temporary,
    ):
        require(row == select(home, args.name), "Chat changed during lookup.")
        archive = Path(temporary) / "history.zst"
        cwd = args.cd or root
        if not args.cd:
            old = Path(row["cwd"])
            base = operator / "programming"
            if old.is_relative_to(base / "media") and args.land == "media":
                cwd = str(Path(root) / old.relative_to(base / "media"))
            elif (
                old.is_relative_to(base)
                and not old.is_relative_to(base / "media")
                and args.land == "general"
            ):
                cwd = str(Path(root) / old.relative_to(base))
        export(home, row, cwd, archive)
        with unix_connect(sock, compression=None, open_timeout=30) as client:
            Receiver(client, root).import_chat(row, cwd, archive)
    print(f"Imported {row['name']!r} into {args.land}. Original retained offline.")


if __name__ == "__main__":
    try:
        main()
    except BlockingIOError:
        raise SystemExit("Still loaded. Unload the chat first.") from None
    except ValueError as error:
        raise SystemExit(str(error)) from None
