"""The terminal and model transports may split a message at any byte."""

import unittest

from inference import encode, project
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
            "metadata": {"title": "host-only"},
            "tools": [],
        }
        payload = project(encode(request), profile)
        self.assertIn(b"Describe <tool_call>.", payload)
        self.assertNotIn(b"host-only", payload)
        call = {"type": "function_call", "name": "sample"}
        for change in ({"tools": [call]}, {"input": [prompt, call]}):
            with self.assertRaises(ValueError):
                project(encode(request | change), profile)
