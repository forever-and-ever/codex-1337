"""The terminal and model transports may split a message at any byte."""

import os
import tempfile
import unittest
from pathlib import Path

from inference import Chat, decode, encode, project
from login import open_prompt
from screen import Paint
from settings import Settings


class Boundary(unittest.TestCase):
    def test_terminal_commands_stay_local_across_split_writes(self) -> None:
        # An OSC may span reads, including between the two terminator bytes.
        block = (
            "α\x1b[1;34mtext\x1b[m\x1b]0;title\x07\x1b]52;p;private\x1b\\"
            "\x1b]8;;https://example.invalid\x07π\x1b]8;;\x07"
        ).encode()
        for split in range(len(block) + 1):
            output, answers = bytearray(), bytearray()
            paint = Paint()
            for data in (block[:split], block[split:]):
                paint.render(data, output, answers)
            self.assertEqual(output, "α\x1b[1;34mtext\x1b[mπ".encode())
            self.assertFalse(answers)

    def test_worker_receives_text_not_capabilities(self) -> None:
        profile = Settings("offline", "local", 30, 2, 32768, 4096)
        prompt = {"type": "message", "role": "user", "content": "Describe <tool_call>."}
        request = {
            "stream": True,
            "model": profile.model,
            "input": [prompt],
            "instructions": "client override",
            "metadata": {"title": "host-only"},
            "tools": [],
        }
        # Treat neither the client's instructions nor an edit during the session
        # as authority to replace the login snapshot.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "prompt.md"
            path.touch(mode=0o600)
            initial = "One.\nΔ two."
            path.write_text(initial)
            with os.fdopen(open_prompt(path), "rb", buffering=0) as handle:
                chat = Chat.load(profile, Path(f"/proc/self/fd/{handle.fileno()}"))
            path.write_text("Next login.")
            payload = project(encode(request), chat)
            self.assertEqual(decode(payload)["instructions"], initial)
            self.assertEqual(Chat.load(profile, path).instructions, "Next login.")
            path.chmod(0o644)
            with self.assertRaises(ValueError):
                open_prompt(path)
        self.assertIn(b"Describe <tool_call>.", payload)
        self.assertNotIn(b"host-only", payload)
        call = {"type": "function_call", "name": "sample"}
        for change in ({"tools": [call]}, {"input": [prompt, call]}):
            with self.assertRaises(ValueError):
                project(encode(request | change), chat)
