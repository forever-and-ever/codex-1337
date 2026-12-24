"""Pass terminal paint, not arbitrary terminal commands. Only keys renew the lease."""

import codecs
import errno
import os
import re
import select
import termios
import time

import review

# Text, cursor movement, erasure, SGR, scrolling, cursor shape and keyboard mode.
# Never forward a string command (OSC, DCS, APC, etc.) or a window operation.
PAINT = re.compile(
    r"(?:\x1b\[(?:[0-9;:]*[@ABCDEFGHJKLMPSTX\x60adefmrsu]|\d* q|[<>=][0-9;]*u"
    r"|\?(?:1|7|12|25|100[0234]|1049|2004|2026)[hl])|\x1b[78DEM=>])"
)
QUERIES = {
    "\x1b[c": b"\x1b[?1;2c",
    "\x1b[0c": b"\x1b[?1;2c",
    "\x1b[?u": b"\x1b[?0u",
    "\x1b[6n": b"\x1b[1;1R",
    "\x1b]10;?": b"\x1b]10;rgb:d0d0/d0d0/d0d0\x1b\\",
    "\x1b]11;?": b"\x1b]11;rgb:1515/1515/1515\x1b\\",
}
UNPRINTABLE = re.compile(r"[\x00-\x07\x0b\x0c\x0e-\x1f\x7f-\x9f]")
CSI_END = re.compile(r"[@-~]")
STRING_END = re.compile(r"\x07|\x1b\\")
# Force SGR before enabling tracking, including during terminal reconfiguration.
TRACK = re.compile(r"\x1b\[\?100[023]h")
REPORT = re.compile(rb"\x1b\[(?:[IO]|<[0-9;]+[Mm]|[0-9]+;[0-9]+;[0-9]+M)")


class Keyboard:
    """Pass input immediately. Classify it independently of read boundaries."""

    def __init__(self) -> None:
        self.pending = bytearray()

    def activity(self, data: bytes) -> bool:
        key = False
        for byte in data:
            if not self.pending:
                if byte == 27:
                    self.pending.append(byte)
                else:
                    key = True
                continue
            if byte == 27:
                self.pending[:] = b"\x1b"
                continue
            self.pending.append(byte)
            if self.pending == b"\x1b[":
                continue
            if self.pending.startswith(b"\x1b[M"):
                # Defensive handling of X10, including UTF-8 coordinates.
                fields = self.pending[3:]
                if len(fields) < 12:
                    # A trailing incomplete character must not finish the packet.
                    decoded, _ = codecs.utf_8_decode(bytes(fields), "replace", False)
                    if len(decoded) < 3:
                        continue
            elif self.pending.startswith(b"\x1b[") and len(self.pending) < 96:
                if byte < 64:
                    continue
                if not REPORT.fullmatch(self.pending):
                    key = True
            elif len(self.pending) < 96:
                key = True
            self.pending.clear()
        return key


class Paint:
    def __init__(self) -> None:
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self.pending = ""
        self.tracking: set[str] = set()

    def render(self, data: bytes, output: bytearray, answers: bytearray) -> None:
        text = self.pending + self.decoder.decode(data)
        start = 0
        while True:
            at = text.find("\x1b", start)
            end = len(text) if at == -1 else at
            output.extend(UNPRINTABLE.sub("", text[start:end]).encode())
            start = end
            if at < 0 or at + 1 == len(text):
                break
            kind = text[at + 1]
            if kind in "]PX^_":
                stop = STRING_END.search(text, at + 2)
                if stop is None:
                    break
                answers.extend(QUERIES.get(text[at : stop.start()], b""))
                start = stop.end()
                continue
            if kind == "[":
                stop = CSI_END.search(text, at + 2)
                if stop is None:
                    break
                start = stop.end()
            else:
                start = at + 2
            escape = text[at:start]
            if PAINT.fullmatch(escape):
                if re.fullmatch(r"\x1b\[\?100[0234][hl]", escape):
                    self.tracking.discard(escape[:-1] + "h")
                    if escape.endswith("h"):
                        self.tracking.add(escape)
                if TRACK.fullmatch(escape):
                    output.extend(b"\x1b[?1006h")
                output.extend(escape.encode())
            else:
                answers.extend(QUERIES.get(escape, b""))
        self.pending = text[start:]
        if len(self.pending) > 16384:
            raise ValueError("Unterminated display command")


def now() -> float:
    return time.clock_gettime(time.CLOCK_BOOTTIME)


def relay(
    master: int,
    children: list[int],
    idle_seconds: int,
    deadline: float,
    gate: review.Gate | None = None,
) -> None:
    """A stalled display or long prefill must not stall expiry or hangup."""
    for fd in (0, 1, master):
        os.set_blocking(fd, False)
    output, keys = bytearray(), bytearray()
    paint = Paint()
    size = termios.tcgetwinsize(0)
    keyboard = Keyboard()
    capacity = 1 << 18
    restore = 0.0
    while (left := deadline - now()) > 0:
        read = children.copy()
        if gate and not output and not restore:
            read.append(gate.requests.fileno())
        if len(output) < capacity and len(keys) < capacity:
            read += [0, master]
        write = ([1] if output else []) + ([master] if keys else [])
        ready, writable, _ = select.select(
            read, write, [], min(left, 0.1 if restore else 0.5)
        )
        if now() >= deadline or any(fd in ready for fd in children):
            return
        current = termios.tcgetwinsize(0)
        if gate and gate.requests.fileno() in ready:
            gate.ask(children, deadline)
            output.extend(
                review.CLEAR + b"\x1b[?1006h" + "".join(sorted(paint.tracking)).encode()
            )
            # Invalidate the inner screen's diff buffer before restoring full size.
            termios.tcsetwinsize(master, (max(1, current[0] - 1), current[1]))
            restore = now() + 0.12
            continue
        if current != size or (restore and now() >= restore):
            restore = 0.0
            termios.tcsetwinsize(master, current)
            size = current
        try:
            if 1 in writable:
                del output[: os.write(1, output)]
            if master in writable:
                del keys[: os.write(master, keys)]
            if 0 in ready:
                data = os.read(0, 16384)
                if not data:
                    return
                # Device queries are answered internally, never by the outer PTY.
                if keyboard.activity(data):
                    deadline = now() + idle_seconds
                keys.extend(data)
            if master in ready:
                data = os.read(master, 16384)
                if not data:
                    return
                paint.render(data, output, keys)
        except BlockingIOError:
            continue
        except OSError as exc:
            if exc.errno != errno.EIO:
                raise
            return
