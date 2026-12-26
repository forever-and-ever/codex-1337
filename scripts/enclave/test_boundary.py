"""The terminal and model transports may split a message at any byte."""

import os
import socket
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

import acquire
from inference import (
    Allowance,
    Chat,
    decode,
    encode,
    event,
    frame,
    packets,
    project,
    response_stream,
)
from login import open_prompt
from screen import Keyboard, Paint
from settings import Settings


class Boundary(unittest.TestCase):
    def test_review_precedes_resolution_and_a_mixed_answer_cannot_dial(self) -> None:
        # Choosing just the first address would let a later resolver or
        # fallback decide whether the approved name reaches a private host.
        with (
            patch.object(socket, "getaddrinfo") as dns,
            patch.object(socket, "socket") as dial,
        ):
            for url in (
                "https://user@example.org/",
                "file:///work/a",
                "http://127.1/",
                "http://[::1]/",
                "http://example.org/%0a",
                "https://example.org/%250d",
                "http://example.org:8000/",
                "http://" + "a" * 56 + ".onion/",
            ):
                with self.assertRaises(ValueError):
                    acquire.parse(url, False)
            public = acquire.parse("https://example.org/docs#intro", False)
            self.assertEqual(public.url, "https://example.org/docs")
            dns.assert_not_called()
            dns.return_value = [
                (socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, 443))
                for address in ("1.1.1.1", "192.168.1.1")
            ]
            with self.assertRaises(acquire.Refused):
                acquire.get(public, None)
            dial.assert_not_called()

            # A dead onion route must not disclose the name to the resolver.
            dns.reset_mock()
            onion = acquire.parse("http://" + "a" * 56 + ".onion/", True)
            channel = dial.return_value.__enter__.return_value
            channel.connect.side_effect = ConnectionRefusedError
            with self.assertRaises(acquire.Refused):
                acquire.get(onion, acquire.TOR_SOCKET)
            dns.assert_not_called()
            dial.assert_called_once_with(socket.AF_UNIX, socket.SOCK_STREAM)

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

        for report in (
            b"\x1b[I",
            b"\x1b[O",
            b"\x1b[<32;48;5M",
            b"\x1b[M !!",
            b"\x1b[M \xc3\x80!",
            b"\x1b[M \xc3\x80\xc4\x80",
            b"\x1b[32;48;5M",
        ):
            for cut in range(len(report) + 1):
                keyboard = Keyboard()
                self.assertFalse(keyboard.activity(report[:cut]))
                self.assertFalse(keyboard.activity(report[cut:]))
                self.assertTrue(keyboard.activity(b"\x1b[A"))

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
        tool = {
            "name": "workspace",
            "type": "function",
            "description": "Run",
            "parameters": {
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"],
                "additionalProperties": False,
            },
        }
        for choice in ("auto", "none"):
            for parallel in (True, False):
                projected = project(
                    encode(
                        dict(
                            request,
                            tools=[tool],
                            tool_choice=choice,
                            parallel_tool_calls=parallel,
                        )
                    ),
                    chat,
                )
                body = decode(projected.payload)
                self.assertEqual(bool(body["tools"]), choice != "none")
                self.assertEqual(
                    body["parallel_tool_calls"], parallel and choice != "none"
                )
                self.assertEqual(
                    int(projected.allowance),
                    0 if choice == "none" else 16 if parallel else 1,
                )
        # A login may add reading, not restore a tool excluded by this step.
        read = {
            "name": "web_read",
            "type": "function",
            "description": "Read",
            "parameters": {
                "type": "object",
                "additionalProperties": False,
                "required": ["page"],
                "properties": {
                    k: {"type": "string"} for k in ("page", "find", "focus")
                },
            },
        }
        only_read = encode(dict(request, tools=[read]))
        with self.assertRaises(ValueError):
            project(only_read, chat)
        reading = replace(chat, settings=replace(chat.settings, web=True))
        self.assertEqual(project(only_read, reading).names, {"web_read"})
        self.assertFalse(
            project(
                encode(dict(request, tools=[read], tool_choice="none")), reading
            ).names
        )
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
        with self.assertRaises(ValueError):
            list(
                response_stream(
                    [*head, end],
                    profile,
                    30,
                    allowance=Allowance.SINGLE,
                    names=frozenset({"web_read"}),
                )
            )
        for permitted, tail in (
            (False, [end]),
            (True, []),
            (True, [end, b"trailing data"]),
        ):
            observed = []
            with self.assertRaises(ValueError):
                observed.extend(
                    response_stream(
                        [*head, *tail],
                        profile,
                        30,
                        allowance=Allowance.SINGLE if permitted else Allowance.NONE,
                    )
                )
            self.assertNotIn(b"function_call", b"".join(observed))
        other = "y" * 32
        second = [
            part.replace(suffix.encode(), other.encode()).replace(
                b'"output_index":0', b'"output_index":1'
            )
            for part in head[2:]
        ]
        finish2 = dict(finish, id="fc_" + other, call_id="call_" + other)
        pair = [
            *head[:-1],
            *second[:-1],
            head[-1],
            second[-1],
            frame(
                event("completed", response=dict(complete, output=[finish, finish2]))
            ),
        ]
        observed = []
        with self.assertRaises(ValueError):
            observed.extend(
                response_stream(pair, profile, 30, allowance=Allowance.SINGLE)
            )
        self.assertNotIn(b"function_call", b"".join(observed))
        batch = response_stream(pair, profile, 30, allowance=Allowance.BATCH)
        self.assertEqual(b"".join(batch).count(b"output_item.done\n"), 2)
        # The worker opens the call while the introductory sentence is
        # still streaming, then closes both items in index order.
        message = {"id": "msg_" + suffix, "type": "message", "role": "assistant"}
        address = {"item_id": message["id"], "output_index": 0, "content_index": 0}
        text = "Checking."
        part = {"type": "output_text", "text": text, "annotations": [], "logprobs": []}
        closed = dict(message, content=[part], status="completed")
        preamble = [
            *head[:2],
            frame(
                event(
                    "output_item.added",
                    output_index=0,
                    item=dict(message, content=[], status="in_progress"),
                )
            ),
            frame(
                event(
                    "content_part.added",
                    part={"type": "output_text", "text": ""},
                    **address,
                )
            ),
            frame(event("output_text.delta", delta=text, **address)),
        ]
        closing = [
            frame(event("output_text.done", text=text, **address)),
            frame(event("content_part.done", part=part, **address)),
            frame(event("output_item.done", output_index=0, item=closed)),
        ]
        receipt = frame(
            event("completed", response=dict(complete, output=[closed, finish2]))
        )
        mixed = [*preamble, *second[:-1], *closing, second[-1], receipt]
        preview = response_stream(mixed, profile, 30, allowance=Allowance.SINGLE)
        self.assertEqual(
            list(packets(preview)),
            list(packets([*preamble, *closing, second[0], second[-1], receipt])),
        )
        for stop in range(len(mixed)):
            observed = []
            with self.assertRaises(ValueError):
                observed.extend(
                    response_stream(
                        mixed[:stop], profile, 30, allowance=Allowance.SINGLE
                    )
                )
            self.assertNotIn(b"function_call", b"".join(observed))
        for unsupported in ("required", {"type": "function"}, None):
            with self.assertRaises(ValueError):
                Allowance.resolve({"tool_choice": unsupported}, True)
        single = response_stream([*head, end], profile, 30, allowance=Allowance.SINGLE)
        self.assertEqual(b"".join(single).count(b"output_item.done\n"), 1)
