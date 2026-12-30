"""Check the embedded reader's actual request bytes with no resolver or external network."""

import io
import runpy
import socket
import unittest
from pathlib import Path
from typing import Self
from unittest.mock import patch

READER = (
    Path(__file__).resolve().parents[2] / "codex-rs/core/src/tools/handlers/page_get.py"
)
get = runpy.run_path(str(READER))["get"]


class Wire:
    def __init__(self, response: bytes) -> None:
        self.request = b""
        self.response = response
        self.targets: list[tuple[str, int]] = []

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *_: object) -> None:
        pass

    def settimeout(self, _: int) -> None:
        pass

    def connect(self, address: tuple[str, int]) -> None:
        self.targets.append(address)

    def sendall(self, data: bytes) -> None:
        self.request += data

    def makefile(self, _: str) -> io.BytesIO:
        return io.BytesIO(self.response)


class PublicReader(unittest.TestCase):
    def test_one_anonymous_request_even_on_redirect(self) -> None:
        url = "http://example.org/document?part=1"
        head = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n"
        for response, expected in [
            (
                head
                + b'<script>never</script><a href="/b">chapter</a><img src="other">',
                "HTTP 200\n<http://example.org/b> chapter",
            ),
            (
                b"HTTP/1.1 302 Found\r\nLocation: /other\r\n\r\n",
                "HTTP 302. Redirect not followed: /other",
            ),
        ]:
            target = ("1.1.1.1", 80)
            answers = [
                (socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "", target)
            ]
            wire = Wire(response)
            with (
                patch.object(socket, "getaddrinfo", return_value=answers) as dns,
                patch.object(socket, "socket", return_value=wire) as dial,
            ):
                self.assertEqual(get(url), expected)
                dns.assert_called_once()
                self.assertEqual(dns.call_args.args, ("example.org.", 80))
                dial.assert_called_once()
                self.assertEqual(wire.targets, [target])
                self.assertEqual(
                    wire.request,
                    b"GET /document?part=1 HTTP/1.1\r\nHost: example.org\r\n"
                    b"User-Agent: Codex-Reader/1.0\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
                )
                answers.append(
                    (
                        socket.AF_INET,
                        socket.SOCK_STREAM,
                        socket.IPPROTO_TCP,
                        "",
                        ("127.0.0.1", 80),
                    )
                )
                with self.assertRaises(ValueError):
                    get(url)
                dial.assert_called_once()


if __name__ == "__main__":
    unittest.main()
