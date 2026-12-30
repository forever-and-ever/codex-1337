"""One anonymous GET for the direct reader. Embedded; stdin holds just the URL."""

import http.client
import ipaddress
import json
import resource
import socket
import ssl
import sys
from contextlib import ExitStack
from html.parser import HTMLParser
from urllib.parse import urljoin, urlsplit

MAX_BODY = 4 << 20
MAX_TEXT = 1 << 20


class Page(HTMLParser):
    """Ignore active content. Links are text, never follow-up requests."""

    def __init__(self, base: str) -> None:
        super().__init__()
        self.base = base
        self.ignore: str | None = None
        self.chunks: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if self.ignore:
            return
        if tag in {"script", "style", "noscript", "svg", "template"}:
            self.ignore = tag
        elif tag in {"p", "br", "div", "li", "tr", "pre", "h1", "h2", "h3", "h4"}:
            self.chunks.append("\n")
        elif tag == "a" and (href := dict(attrs).get("href")) and len(href) <= 768:
            try:
                target = urljoin(self.base, href)
                if urlsplit(target).scheme in {"http", "https"}:
                    self.chunks.append(f" <{target}> ")
            except ValueError:
                pass

    def handle_endtag(self, tag: str) -> None:
        if tag == self.ignore:
            self.ignore = None

    def handle_data(self, data: str) -> None:
        if not self.ignore:
            self.chunks.append(data)

    def text(self) -> str:
        return "\n".join(
            line for part in "".join(self.chunks).splitlines() if (line := part.strip())
        )


def public(address: str) -> bool:
    ip = ipaddress.ip_address(address)
    if not ip.is_global or ip.is_multicast or ip.is_reserved:
        return False
    if isinstance(ip, ipaddress.IPv6Address):
        return (
            ip in ipaddress.ip_network("2000::/3")
            and not ip.sixtofour
            and not ip.teredo
        )
    return True


def destination(host: str, port: int) -> tuple[int, tuple]:
    # Resolve once, reject a mixed answer set and connect to the inspected address.
    answers = socket.getaddrinfo(
        host + ".",
        port,
        type=socket.SOCK_STREAM,
        proto=socket.IPPROTO_TCP,
        flags=socket.AI_ADDRCONFIG,
    )
    if not answers or not all(public(str(row[4][0])) for row in answers):
        raise ValueError
    family, _, _, _, address = min(answers, key=lambda row: row[0] != socket.AF_INET)
    return family, address


def read(url: str, response: http.client.HTTPResponse) -> str:
    if 300 <= response.status < 400:
        redirect = response.getheader("Location", "")
        return f"HTTP {response.status}. Redirect not followed: {redirect[:768]}"
    if (response.getheader("Content-Encoding") or "identity").lower() != "identity":
        raise ValueError
    mime = response.headers.get_content_type()
    if mime not in {
        "text/html",
        "application/xhtml+xml",
        "text/plain",
        "text/markdown",
        "application/json",
    }:
        raise ValueError
    size = response.length
    if size is not None and not 0 <= size <= MAX_BODY:
        raise ValueError
    body = response.read(MAX_BODY + 1)
    if len(body) > MAX_BODY or size is not None and len(body) != size:
        raise ValueError
    charset = response.headers.get_content_charset()
    if charset not in {"utf-8", "iso-8859-1", "windows-1252", "us-ascii"}:
        charset = "utf-8"
    text = body.decode(charset, errors="replace")
    if mime in {"text/html", "application/xhtml+xml"}:
        page = Page(url)
        page.feed(text)
        page.close()
        text = page.text()
    return f"HTTP {response.status}\n{text}"


def get(url: str) -> str:
    if not 1 <= len(url) <= 768 or any(not 33 <= ord(c) <= 126 for c in url):
        raise ValueError
    parts = urlsplit(url)
    host = parts.hostname
    if not host or parts.netloc != host or parts.scheme not in {"http", "https"}:
        raise ValueError
    path = parts.path + ("?" + parts.query if parts.query else "")
    if (
        url != f"{parts.scheme}://{host}{path}"
        or not path.startswith("/")
        or path.startswith("//")
    ):
        raise ValueError
    family, address = destination(host, 443 if parts.scheme == "https" else 80)
    with socket.socket(family, socket.SOCK_STREAM) as conn, ExitStack() as stack:
        conn.settimeout(12)
        conn.connect(address)
        channel = conn
        if parts.scheme == "https":
            context = ssl.create_default_context(
                cafile="/etc/ssl/certs/ca-certificates.crt"
            )
            channel = stack.enter_context(
                context.wrap_socket(conn, server_hostname=host)
            )
        channel.sendall(
            (
                f"GET {path} HTTP/1.1\r\nHost: {host}\r\n"
                "User-Agent: Codex-Reader/1.0\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
            ).encode("ascii")
        )
        with http.client.HTTPResponse(channel) as response:
            response.begin()
            return read(url, response)


if __name__ == "__main__":
    resource.setrlimit(resource.RLIMIT_AS, (256 << 20, 256 << 20))
    resource.setrlimit(resource.RLIMIT_CPU, (5, 5))
    text = get(sys.stdin.buffer.read(769).decode("ascii"))
    print(
        json.dumps(
            {"text": text[:MAX_TEXT], "truncated": len(text) > MAX_TEXT},
            ensure_ascii=False,
        )
    )
