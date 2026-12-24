#!/usr/bin/python3 -B
"""Exercise the packaged reader and consent protocol without a network worker."""

import contextlib
import json
import os
import select
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

from review import Choice, Review


def submit(path: str, **fields: object) -> socket.socket:
    client = socket.socket(socket.AF_UNIX)
    client.settimeout(5)
    client.connect(path)
    request = {
        "tool": "web_open" if "targets" in fields else "web_read",
        "arguments": fields,
    }
    body = json.dumps(request).encode()
    client.sendall(len(body).to_bytes(4) + body)
    return client


def receive(client: socket.socket) -> dict:
    with client, client.makefile("rb") as stream:
        return json.loads(stream.read())


def fixture(path: str, proposals: socket.socket) -> None:
    with submit(
        path, targets=["https://a.example.org/", "https://b.example.org/"]
    ) as client:
        raw, fds, _, _ = socket.recv_fds(proposals, 65536, 4)
        items, focus = json.loads(raw)
        with contextlib.ExitStack() as stack:
            choices = [
                Choice.propose(
                    stack.enter_context(socket.socket(fileno=fd)),
                    item["source"],
                    item["url"],
                    False,
                )
                for item, fd in zip(items, fds, strict=True)
            ]
            batch = Review(choices, focus, False)
            size = (40, 100)
            batch.draw(size)
            batch.key(b"2\r")
            batch.draw(size)
            batch.key(b"e1\r")
            batch.draw(size)
            batch.key(b"\x15https://docs.example.org/manual\r")
            assert not batch.code
            assert b"GET https://docs.example.org/manual" in batch.draw(size)
            decision = batch.key(batch.code.encode() + b"\r")
            assert decision
            parent, child = socket.socketpair(type=socket.SOCK_SEQPACKET)
            with parent, child:
                for item in choices:
                    item.release(parent, confirmed=decision)
                child.settimeout(5)
                url, approved, _, _ = socket.recv_fds(child, 1024, 1)
                assert url == b"https://docs.example.org/manual" and len(approved) == 1
                assert not select.select([child], [], [], 0)[0]
                with socket.socket(fileno=approved[0]) as peer:
                    peer.settimeout(5)
                    assert peer.recv(1) == b"1"
                    html = (
                        '<meta charset="Shift_JIS"><title>例</title><script>synthetic noise</script>'
                        '<p>local <a href="#entry">jump</a>, here</p><p>2<sup>31</sup></p>'
                        '<table id="entry"><tr><th>type</th><th>affinity</th></tr>'
                        "<tr><td><p>BIGINT<br>INT</p></td><td>INTEGER</td></tr></table>"
                        + "".join(f"<p>row {i}</p>" for i in range(750))
                    ).encode("shift_jis")
                    peer.sendall(
                        json.dumps(
                            {"status": 200, "mime": "text/html", "length": len(html)}
                        ).encode()
                        + b"\n"
                        + html
                    )
        first, refused = receive(client)["results"]
        assert refused["error"] == "Declined." and first["title"] == "例"
        assert first["url"] == url.decode()
        page = first["page"]

    def read(**fields: str) -> dict:
        return receive(submit(path, page=page, **fields))

    assert "2^{31}" in first["text"] and "synthetic noise" not in first["text"]
    assert read(find="jump, here")["matches"] == 1
    assert read(find="[l1]")["matches"] == 0
    assert "BIGINT INT | INTEGER" in read(find="BIGINT")["text"]
    assert "type | affinity" in read(find="BIGINT")["text"]
    jump = receive(submit(path, targets=[page + ":l1"]))["results"][0]
    assert jump["page"] == page and jump["text"].startswith("b3:")
    assert "error" in receive(submit(path, page=page + ":b0"))
    view = read()
    rows = []
    while True:
        rows.extend(line for line in view["text"].splitlines() if ": row " in line)
        if "next" not in view:
            break
        view = receive(submit(path, page=view["next"]))
    assert rows == [f"b{i + 5}: row {i}" for i in range(750)]
    assert not select.select([proposals], [], [], 0)[0]

    with submit(path, targets=["https://docs.example.org/cancel"]):
        _, fds, _, _ = socket.recv_fds(proposals, 65536, 1)
    with socket.socket(fileno=fds[0]) as peer:
        peer.settimeout(5)
        assert peer.recv(1) == b""


def check(binary: Path) -> None:
    runtime = (
        Path(os.environ["XDG_RUNTIME_DIR"])
        if "XDG_RUNTIME_DIR" in os.environ
        else Path.home() / ".codex/tmp"
    )
    with (
        tempfile.TemporaryDirectory(dir=runtime) as directory,
        socket.socket(socket.AF_UNIX) as listener,
    ):
        path = directory + "/reader"
        listener.bind(path)
        listener.listen(1)
        gate, engine = socket.socketpair(type=socket.SOCK_SEQPACKET)
        with (
            gate,
            engine,
            subprocess.Popen([binary], stdin=listener, stdout=engine) as process,
        ):
            engine.close()
            gate.settimeout(5)
            try:
                fixture(path, gate)
            finally:
                process.terminate()


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(strict=True))
