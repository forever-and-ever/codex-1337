"""Host choices that may cross the boundary. No paths, credentials or prompts."""

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Self


@dataclass(frozen=True, slots=True)
class Settings:
    account: str
    model: str
    idle_minutes: int
    threads: int
    context: int
    reply: int
    memory_gib: int = 72
    tasks: int = 256
    web: bool = False
    tor: int | str | None = None

    def __post_init__(self) -> None:
        if type(self.web) is not bool:
            raise ValueError("Invalid web profile")
        if self.tor is not None and not (
            (type(self.tor) is int and 1 <= self.tor <= 65535)
            or (
                isinstance(self.tor, str)
                and re.fullmatch(r"[A-Za-z0-9][\w.-]{0,100}", self.tor, re.ASCII)
            )
        ):
            raise ValueError("Expected a Tor port or a socket name under /run")
        if not re.fullmatch(r"[a-z][a-z0-9_-]{1,30}", self.account):
            raise ValueError("Invalid login")
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}", self.model):
            raise ValueError("Expected a local model name")
        if not all(
            type(x) is int
            for x in (
                self.idle_minutes,
                self.threads,
                self.context,
                self.reply,
                self.memory_gib,
                self.tasks,
            )
        ):
            raise ValueError("Expected integer limits")
        if not (
            1 <= self.memory_gib <= 1024 and self.threads + 64 <= self.tasks <= 4096
        ):
            raise ValueError("Invalid session budget")
        if not (1 <= self.idle_minutes <= 120 and 1 <= self.threads <= 256):
            raise ValueError("Invalid idle or worker limits")
        if not (1 <= self.reply <= self.context // 4 and self.context <= 262144):
            raise ValueError("Invalid inference limits")

    @classmethod
    def parse(cls, fields: dict) -> Self:
        # Updates also load the previous package, which used zero for no route.
        if "tor_port" in fields:
            fields = fields.copy()
            port = fields.pop("tor_port")
            if type(port) is not int or "tor" in fields:
                raise ValueError("Invalid or ambiguous Tor route")
            fields["tor"] = port or None
        return cls(**fields)

    @classmethod
    def load(cls, directory: Path) -> Self:
        return cls.parse(json.loads((directory / "settings.json").read_bytes()))
