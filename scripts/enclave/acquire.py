"""One explicit HTTP GET. No redirects, session, cookies, site configuration or client identity."""

import contextlib
import http.client
import ipaddress
import json
import os
import re
import select
import socket
import ssl
import stat
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path
from typing import NamedTuple

MAX_BODY = 4 << 20
MAX_URL = 768
DEADLINE = 20
TOR_SOCKET = "/tor.sock"
ONION = re.compile(r"(?:[a-z0-9-]+\.)*[a-z2-7]{56}\.onion")
DOMAIN = re.compile(r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}")
ESCAPE = re.compile(r"%(?![A-Fa-f0-9]{2})")
OPAQUE = re.compile(r"[a-zA-Z0-9_-]{80,}")
RESERVED = (
    ".localhost",
    ".local",
    ".internal",
    ".home",
    ".arpa",
    ".invalid",
    ".test",
    ".example",
    ".lan",
)


class Refused(ValueError):
    """Fixed public diagnostic, never an exception containing remote input."""


class Target(NamedTuple):
    url: str
    host: str
    secure: bool
    onion: bool
    path: str
    decoded: str

    @property
    def port(self) -> int:
        return 443 if self.secure else 80


def parse(raw: str, tor: bool) -> Target:
    """The preview and the wire use the same ASCII spelling. Never resolve here."""
    if (
        not isinstance(raw, str)
        or not re.fullmatch(r"[!-~]{1,2048}", raw)
        or "\\" in raw
    ):
        raise ValueError("Use a printable ASCII URL.")
    parts = urllib.parse.urlsplit(raw)
    host = parts.hostname or ""
    if (
        parts.scheme not in ("https", "http")
        or parts.netloc.lower() != host
        or not DOMAIN.fullmatch(host)
        or len(host) > 253
        or "xn--" in host
        or host.endswith(RESERVED)
    ):
        raise ValueError(
            "Use a public DNS name, HTTP(S) and a standard port, without credentials."
        )
    onion = host.endswith(".onion")
    if onion and (not tor or not ONION.fullmatch(host)):
        raise ValueError("A v3 onion and a configured Tor route are required.")
    path = (parts.path or "/") + ("?" + parts.query if parts.query else "")
    url = f"{parts.scheme}://{host}{path}"
    if len(url) > MAX_URL or ESCAPE.search(path) or path.startswith("//"):
        raise ValueError("URL too long or ambiguous. Use a short, explicit GET.")
    try:
        decoded = urllib.parse.unquote(path, errors="strict")
    except UnicodeError:
        raise ValueError("Use UTF-8 query text.") from None
    if (
        any(part in (".", "..") for part in decoded.partition("?")[0].split("/"))
        or not decoded.isprintable()
        or "\\" in decoded
        or re.search(r"%[a-fA-F0-9]{2}", decoded)
        or OPAQUE.search(decoded)
    ):
        raise ValueError("Unreadable URL. Remove opaque data or nested encoding.")
    return Target(url, host, parts.scheme == "https", onion, path, decoded)


def public(address: str) -> bool:
    ip = ipaddress.ip_address(address)
    if (
        not ip.is_global
        or ip.is_multicast
        or ip.is_reserved
        or ip.is_loopback
        or ip.is_link_local
    ):
        return False
    if isinstance(ip, ipaddress.IPv6Address):
        # Admit native public unicast only, not embedded addresses or transition routes.
        return (
            ip in ipaddress.ip_network("2000::/3")
            and ip.sixtofour is None
            and ip.teredo is None
        )
    return True


def destination(target: Target) -> tuple[int, tuple]:
    answers = socket.getaddrinfo(
        target.host + ".",
        target.port,
        type=socket.SOCK_STREAM,
        proto=socket.IPPROTO_TCP,
        flags=socket.AI_ADDRCONFIG,
    )
    if not answers or not all(
        isinstance(host := row[4][0], str) and public(host) for row in answers
    ):
        raise Refused("Destination is not public.")
    family, _, _, _, address = min(answers, key=lambda row: row[0] != socket.AF_INET)
    return family, address


def exact(channel: socket.socket, length: int) -> bytes:
    data = bytearray()
    while len(data) < length:
        part = channel.recv(length - len(data))
        if not part:
            raise OSError("Incomplete proxy reply")
        data.extend(part)
    return bytes(data)


def tor_route(channel: socket.socket, target: Target) -> None:
    """SOCKS5 with remote name resolution. Only for explicit onion targets."""
    channel.sendall(b"\x05\x01\x00")
    if exact(channel, 2) != b"\x05\x00":
        raise OSError("Proxy unavailable")
    name = target.host.encode("ascii")
    channel.sendall(
        b"\x05\x01\x00\x03" + bytes([len(name)]) + name + target.port.to_bytes(2)
    )
    reply = exact(channel, 4)
    if reply[:3] != b"\x05\x00\x00" or reply[3] not in (1, 3, 4):
        raise OSError("Proxy refused destination")
    length = exact(channel, 1)[0] if reply[3] == 3 else {1: 4, 4: 16}[reply[3]]
    exact(channel, length + 2)


def get(target: Target, proxy: int | str | None) -> tuple[dict, bytes]:
    if not target.onion:
        family, address = destination(target)
    elif proxy == TOR_SOCKET:
        family, address = socket.AF_UNIX, TOR_SOCKET
    elif isinstance(proxy, int) and proxy:
        family, address = socket.AF_INET, ("127.0.0.1", proxy)
    else:
        raise Refused("Tor route unavailable.")
    with (
        socket.socket(family, socket.SOCK_STREAM) as conn,
        contextlib.ExitStack() as stack,
    ):
        conn.settimeout(12)
        try:
            conn.connect(address)
        except OSError:
            if target.onion:
                raise Refused("Tor proxy unavailable.") from None
            raise
        if target.onion:
            tor_route(conn, target)
        channel = conn
        if target.secure:
            context = ssl.create_default_context(
                cafile="/etc/ssl/certs/ca-certificates.crt"
            )
            channel = stack.enter_context(
                context.wrap_socket(conn, server_hostname=target.host)
            )
        channel.sendall(
            (
                f"GET {target.path} HTTP/1.1\r\nHost: {target.host}\r\n"
                "User-Agent: Codex-Reader/1.0\r\nAccept-Encoding: identity\r\n"
                "Accept: text/html, text/plain, application/json, text/markdown, application/xhtml+xml\r\n"
                "Connection: close\r\n\r\n"
            ).encode("ascii")
        )
        with http.client.HTTPResponse(channel) as response:
            response.begin()
            info = {"status": response.status}
            if 300 <= response.status < 400 and (
                location := response.getheader("Location")
            ):
                if not re.fullmatch(r"[!-~]{1,2048}", location):
                    raise Refused("Unusable redirect.")
                return {**info, "location": location}, b""
            if (
                response.getheader("Content-Encoding") or "identity"
            ).lower() != "identity":
                raise Refused("Unsupported response encoding.")
            mime = response.headers.get_content_type()
            if mime not in {
                "text/html",
                "text/plain",
                "text/markdown",
                "application/json",
                "application/xhtml+xml",
            }:
                raise Refused("Unsupported content type.")
            length = response.length
            if length is not None and length > MAX_BODY:
                raise Refused("Page exceeds 4 MiB.")
            body = response.read(MAX_BODY + 1)
            if len(body) > MAX_BODY or (length is not None and len(body) != length):
                raise Refused("Oversize or incomplete page.")
            return {
                **info,
                "mime": mime,
                "charset": (response.headers.get_content_charset() or "")[:64],
            }, body


def fetch(route: str) -> None:
    import resource

    resource.setrlimit(resource.RLIMIT_AS, (192 << 20, 192 << 20))
    body = b""
    try:
        proxy = TOR_SOCKET if route == TOR_SOCKET else int(route) or None
        target = parse(
            sys.stdin.buffer.read(MAX_URL + 1).decode("ascii"), proxy is not None
        )
        header, body = get(target, proxy)
        header["length"] = len(body)
    except Refused as refusal:
        header = {"error": str(refusal)}
    except ssl.SSLError:
        header = {"error": "TLS verification or handshake failed."}
    except socket.gaierror:
        header = {"error": "Name resolution failed."}
    except (OSError, http.client.HTTPException):
        header = {"error": "Connection failed or incomplete response."}
    except (ValueError, OverflowError):
        header = {"error": "Invalid URL or malformed response."}
    sys.stdout.buffer.write(json.dumps(header).encode("ascii") + b"\n" + body)


def serve(route: str) -> None:
    """Never parse a response here. Losing the per-target channel cancels the job."""
    with socket.socket(fileno=0) as control:
        while True:
            data, fds, flags, _ = socket.recv_fds(control, MAX_URL, 1)
            if (
                flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC)
                or not data
                or len(fds) != 1
            ):
                return
            with socket.socket(fileno=fds[0]) as peer:
                peer.settimeout(5)
                try:
                    if peer.recv(1) != b"1":
                        continue
                except OSError:
                    continue
                if select.select([peer], [], [], 0)[0]:
                    continue
                peer.setblocking(True)
                with subprocess.Popen(
                    [sys.executable, "-ISB", "/acquire.py", "get", route],
                    stdin=subprocess.PIPE,
                    stdout=peer.fileno(),
                    stderr=subprocess.DEVNULL,
                    env={},
                ) as worker:
                    assert worker.stdin is not None
                    worker.stdin.write(data)
                    worker.stdin.close()
                    end = time.monotonic() + DEADLINE
                    with os.fdopen(
                        os.pidfd_open(worker.pid), "rb", buffering=0
                    ) as child:
                        ready, _, _ = select.select(
                            [peer, child], [], [], max(0, end - time.monotonic())
                        )
                        if child not in ready:
                            worker.kill()


def launch(
    root: Path, tor: int | str | None, channel: socket.socket
) -> subprocess.Popen:
    """Start with the host route, but no terminal, vault, model files or host identity."""
    from login import SUPERVISOR

    args = [
        "/usr/bin/bwrap",
        "--unshare-all",
        "--share-net",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--dev",
        "/dev",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
    ]
    for path in (
        "/usr/lib/python3.14",
        "/usr/bin/python3.14",
        "/etc/resolv.conf",
        "/etc/ssl/certs/ca-certificates.crt",
        *("/usr/lib/" + lib for lib in SUPERVISOR.split()),
    ):
        args += ["--ro-bind", path, path]
    with contextlib.ExitStack() as stack:
        fds = ()
        if isinstance(tor, str):
            # Pin one socket, not its directory. Opening the inode does not
            # connect or activate the service before a reviewed GET.
            route = TOR_SOCKET
            with contextlib.suppress(FileNotFoundError):
                fd = os.open(Path("/run") / tor, os.O_PATH | os.O_NOFOLLOW)
                stack.callback(os.close, fd)
                if stat.S_ISSOCK(os.fstat(fd).st_mode):
                    args += ["--ro-bind-fd", str(fd), TOR_SOCKET]
                    fds = (fd,)
        else:
            route = str(tor or 0)
        args += [
            "--perms",
            "0000",
            "--tmpfs",
            "/usr/lib/python3.14/site-packages",
            "--ro-bind",
            str(root / "acquire.py"),
            "/acquire.py",
            "--chdir",
            "/",
            "--remount-ro",
            "/",
            "/usr/bin/python3.14",
            "-ISB",
            "/acquire.py",
            "serve",
            route,
        ]
        return subprocess.Popen(
            args,
            stdin=channel.fileno(),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            pass_fds=fds,
            cwd="/",
            env={},
        )


if __name__ == "__main__":
    (serve if sys.argv[1] == "serve" else fetch)(sys.argv[2])
