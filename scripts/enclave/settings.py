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

    def __post_init__(self) -> None:
        if not re.fullmatch(r"[a-z][a-z0-9_-]{1,30}", self.account):
            raise ValueError("Invalid login")
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}", self.model):
            raise ValueError("Expected a local model name")
        if not all(
            type(x) is int
            for x in (self.idle_minutes, self.threads, self.context, self.reply)
        ):
            raise ValueError("Expected integer limits")
        if not (1 <= self.idle_minutes <= 120 and 1 <= self.threads <= 256):
            raise ValueError("Invalid idle or worker limits")
        if not (1 <= self.reply <= self.context // 4 <= 262144):
            raise ValueError("Invalid inference limits")

    @classmethod
    def load(cls, directory: Path) -> Self:
        return cls(**json.loads((directory / "settings.json").read_bytes()))
