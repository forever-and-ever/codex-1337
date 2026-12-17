"""The terminal and model transports may split a message at any byte."""

import os
import tempfile
import unittest
from pathlib import Path

from inference import Chat, decode, encode, event, frame, project, response_stream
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

    def test_worker_receives_only_the_login_prompt_and_declared_workspace(self) -> None:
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
            payload = project(encode(request), chat).payload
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

    def test_command_is_inert_until_accounted_and_closed(self) -> None:
        # The Codex client can dispatch as soon as output_item.done arrives.
        # A cut after that event but before final usage must not run a command.
        profile = Settings("offline", "local", 30, 2, 32768, 4096)
        suffix = "x" * 32
        start = {"object": "response", "id": "resp_" + suffix, "status": "in_progress"}
        call = {
            "id": "fc_" + suffix,
            "call_id": "call_" + suffix,
            "type": "function_call",
            "name": "workspace",
        }
        command = '{"command":"cat notes"}'
        finish = dict(call, arguments=command, status="completed")
        usage = {
            "input_tokens": 30,
            "output_tokens": 10,
            "total_tokens": 40,
            "input_tokens_details": {"cached_tokens": 0},
        }
        complete = dict(
            start,
            output=[finish],
            model="local",
            status="completed",
            usage=usage,
            created_at=1,
        )
        head = [
            frame(event("created", response=start)),
            frame(event("in_progress", response=start)),
            frame(
                event(
                    "output_item.added",
                    output_index=0,
                    item=dict(call, arguments="", status="in_progress"),
                )
            ),
            frame(
                event(
                    "function_call_arguments.delta",
                    item_id=call["id"],
                    output_index=0,
                    delta=command,
                )
            ),
            frame(event("output_item.done", output_index=0, item=finish)),
        ]
        end = frame(event("completed", response=complete))
        for permitted, tail in (
            (False, [end]),
            (True, []),
            (True, [end, b"trailing data"]),
        ):
            observed = []
            with self.assertRaises(ValueError):
                observed.extend(
                    response_stream([*head, *tail], profile, 30, workspace=permitted)
                )
            self.assertNotIn(b"function_call", b"".join(observed))
        packets = response_stream([*head, end], profile, 30, workspace=True)
        self.assertEqual(b"".join(packets).count(b"output_item.done\n"), 1)
