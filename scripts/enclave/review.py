"""Human consent lives on the outer terminal, not the application's PTY."""

import contextlib
import json
import os
import secrets
import select
import socket
import termios
import time
from dataclasses import dataclass
from typing import Self

import acquire

CLEAR = b"\x1b[?2026l\x1b[0m\x1b[r\x1b[?7h\x1b[?25l\x1b[H\x1b[2J"


def quote(text: str) -> str:
    return json.dumps(text, ensure_ascii=True)


@dataclass
class Choice:
    peer: socket.socket
    source: str
    url: str
    target: acquire.Target | None
    error: str
    selected: bool

    @classmethod
    def propose(cls, peer: socket.socket, source: str, url: str, tor: bool) -> Self:
        try:
            target = acquire.parse(url, tor)
        except ValueError:
            return cls(
                peer,
                source,
                url,
                None,
                "Not a short, readable public GET on an available route.",
                False,
            )
        return cls(peer, source, url, target, "", True)

    def release(self, control: socket.socket, *, confirmed: bool) -> None:
        # This exact socket belongs to this proposal only. The reader must still
        # acknowledge a live caller. The network side never accepts a URL from it.
        target = self.target if self.selected and confirmed else None
        url = target.url if target else None
        # Fragments belong to the local observation only.
        local = url
        if url and "#" in self.url:
            local = url + "#" + self.url.split("#", 1)[1]
        with contextlib.suppress(OSError):
            self.peer.setblocking(False)
            self.peer.sendall(
                json.dumps((local, self.error or "Declined.")).encode() + b"\n"
            )
            if url:
                socket.send_fds(control, [url.encode("ascii")], [self.peer.fileno()])


class Review:
    def __init__(self, choices: list[Choice], focus: str, tor: bool) -> None:
        self.choices = choices
        self.tor = tor
        self.focus = focus
        self.edit: int | None = None
        self.line = ""
        self.page = 0
        self.last = False
        self.code = ""
        self.dimensions = (0, 0)

    def reset(self) -> None:
        self.code = self.line = ""
        self.page = 0
        self.last = False
        self.edit = None

    def details(self) -> list[str]:
        rows = []
        for index, choice in enumerate(self.choices, 1):
            mark = "x" if choice.selected else " "
            title = f"[{mark}] {index}"
            if target := choice.target:
                route = "Tor" if target.onion else "Direct"
                origin = (
                    "" if choice.source == "direct" else "   " + quote(choice.source)
                )
                rows.append(f"{title}   {route}{origin}")
                rows.append("GET " + target.url)
                if target.decoded != target.path:
                    rows.append("Decoded path and query: " + quote(target.decoded))
            else:
                rows.append(f"{title}   {choice.error}")
                rows.append(quote(choice.url))
            rows.append("")
        if self.focus:
            rows.append("Local focus: " + quote(self.focus))
        return rows

    def draw(self, dimensions: tuple[int, int]) -> bytes:
        if self.dimensions != dimensions:
            self.dimensions = dimensions
            self.reset()
        height, width = dimensions
        width -= 1
        if width < 46 or height < 10:
            return CLEAR + b"Enlarge window or Esc to decline"
        wrapped = [
            row[i : i + width]
            for row in self.details()
            for i in range(0, max(len(row), 1), width)
        ]
        room = height - 6
        pages = 1 + (len(wrapped) - 1) // room
        self.last = self.page == pages - 1
        start = self.page * room
        suffix = "" if pages == 1 else f"   page {self.page + 1}/{pages}"
        rows = [f"\x1b[1;36mWeb request{suffix}\x1b[0m", ""]
        rows.extend(wrapped[start : start + room])
        if self.edit is not None:
            rows += [
                "Enter: review edit   Ctrl+U: clear   Esc: back",
                f"URL {self.edit + 1}: " + self.line[-(width - 8) :],
            ]
        else:
            count = len(self.choices)
            toggle = f"1-{count} toggle   " if count > 1 else ""
            rows.append(
                toggle
                + ("e1 edit URL" if count == 1 else f"e1-e{count} edit")
                + "   Esc decline"
            )
            if not self.last:
                rows.append("n: next page")
            elif any(c.selected for c in self.choices):
                if not self.code:
                    self.code = f"{secrets.randbelow(10000):04d}"
                rows.append(f"Send selected: type {self.code} then Enter")
            else:
                rows.append("No requests selected")
            if self.page:
                rows[-1] += "   p back"
            rows.append("> " + self.line[: width - 2])
        return CLEAR + "\r\n".join(rows).encode("ascii")

    def key(self, data: bytes) -> bool | None:
        for byte in data:
            if byte in (3, 4):
                return False
            if byte == 27:
                if self.edit is None:
                    return False
                self.reset()
                return None
            if byte in (8, 127):
                self.line = self.line[:-1]
            elif byte == 21:
                self.line = ""
            elif byte in (10, 13):
                line, self.line = self.line, ""
                if self.edit is not None:
                    old = self.choices[self.edit]
                    self.choices[self.edit] = Choice.propose(
                        old.peer, "edited", line, self.tor
                    )
                    self.reset()
                elif self.code and self.last and line == self.code:
                    return True
                elif line == "n" and not self.last:
                    self.page += 1
                elif line == "p" and self.page:
                    self.page -= 1
                    self.code = ""
                elif len(line) in (1, 2) and line[-1] in "1234":
                    index = int(line[-1]) - 1
                    if index < len(self.choices):
                        choice = self.choices[index]
                        if line.startswith("e"):
                            self.edit = index
                            self.line = choice.url if choice.target else ""
                        elif len(line) == 1 and choice.target:
                            choice.selected = not choice.selected
                            self.reset()
                # Do not carry a second command across an edit or page change.
                return None
            elif 32 <= byte < 127 and len(self.line) < (
                acquire.MAX_URL if self.edit is not None else 4
            ):
                self.line += chr(byte)
        return None


class Gate:
    def __init__(self, requests: socket.socket, control: socket.socket, tor: bool):
        self.requests = requests
        self.control = control
        control.setblocking(False)
        self.tor = tor

    def ask(self, children: list[int], deadline: float) -> None:
        raw, fds, flags, _ = socket.recv_fds(self.requests, 64 << 10, 4)
        with contextlib.ExitStack() as stack:
            peers = [stack.enter_context(socket.socket(fileno=fd)) for fd in fds]
            if (
                flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC)
                or not 1 <= len(peers) <= 4
            ):
                raise OSError("Missing review channels")
            targets, focus = json.loads(raw)
            choices = [
                Choice.propose(peer, item["source"], item["url"], self.tor)
                for item, peer in zip(targets, peers, strict=True)
            ]
            decision = Review(choices, focus, self.tor)
            approved = any(c.selected for c in choices) and self.confirm(
                decision, children, peers, deadline
            )
            for choice in choices:
                choice.release(self.control, confirmed=approved)

    @staticmethod
    def confirm(
        review: Review, children: list[int], peers: list[socket.socket], deadline: float
    ) -> bool:
        def clock() -> float:
            return time.clock_gettime(time.CLOCK_BOOTTIME)

        end = min(deadline, clock() + 180)
        size = termios.tcgetwinsize(0)
        output = bytearray(
            b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l" + review.draw(size)
        )
        while (left := end - clock()) > 0:
            read, write, _ = select.select(
                [*children, *peers, 0], [1] if output else [], [], min(left, 0.25)
            )
            if clock() >= end or any(fd != 0 for fd in read):
                return False
            current = termios.tcgetwinsize(0)
            if current != size:
                size = current
                output[:] = review.draw(size)
                continue
            if 1 in write:
                del output[: os.write(1, output)]
            if 0 in read:
                data = os.read(0, 4096)
                if not data:
                    raise OSError("Terminal closed")
                if output:
                    if 27 in data or 3 in data:
                        return False
                    continue
                answer = review.key(data)
                if answer is not None:
                    return answer
                output.extend(review.draw(size))
        return False
