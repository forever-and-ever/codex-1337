"""One command per PID namespace, with only /work shared across calls."""

import ctypes as c
import json
import os
import resource
import select
import socket
import subprocess
import time
from typing import Protocol

LIMIT = 32 << 10
UID = 1004
SOCKET = "/box/run/workspace.sock"


NAMESPACES = os.CLONE_NEWPID | os.CLONE_NEWNET | os.CLONE_NEWIPC
LIBC = c.CDLL(None, use_errno=True)


class Filter(Protocol):
    def __call__(
        self, highest: socket.AddressFamily, *, factory: bool = False
    ) -> None: ...


def capabilities(*, construct: bool, active: bool) -> None:
    # Linux capability ABI v3. Never retain userns root, DAC or chroot rights.
    header = (c.c_uint32 * 2)(0x20080522, 0)
    admin = 1 << 21  # CAP_SYS_ADMIN in the enclosure's user namespace only
    data = (c.c_uint32 * 6)(admin if active else 0, admin if construct else 0)
    if LIBC.capset(header, data):
        raise OSError(c.get_errno(), "Cannot restrict command factory")


def factory(restrict: Filter) -> None:
    if LIBC.prctl(8, 1, 0, 0, 0):  # PR_SET_KEEPCAPS
        raise OSError(c.get_errno(), "Cannot construct command factory")
    os.setgroups([])
    os.setgid(UID)
    os.setuid(UID)
    capabilities(construct=True, active=False)
    if LIBC.prctl(8, 0, 0, 0, 0):
        raise OSError(c.get_errno(), "Cannot clear keepcaps")
    restrict(socket.AF_UNIX, factory=True)


def limits() -> None:
    for kind, value in (
        (resource.RLIMIT_NPROC, 32),
        (resource.RLIMIT_NOFILE, 128),
        (resource.RLIMIT_CPU, 60),
        (resource.RLIMIT_AS, 512 << 20),
        (resource.RLIMIT_FSIZE, 256 << 20),
    ):
        resource.setrlimit(kind, (value, value))


def run(peer: socket.socket, command: bytes) -> tuple[int, str]:
    # The shell is PID 1. Even a daemonized descendant dies with it.
    with subprocess.Popen(
        ["/bin/bash", "--noprofile", "--norc", "-s"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env={"PATH": "/bin", "HOME": "/work", "LANG": "C.UTF-8"},
        start_new_session=True,
        bufsize=0,
    ) as job:
        assert job.stdin is not None and job.stdout is not None
        try:
            deadline = time.monotonic() + 60
            data = memoryview(command)
            output = bytearray()
            os.set_blocking(job.stdin.fileno(), False)
            with os.fdopen(os.pidfd_open(job.pid), "rb", buffering=0) as exited:
                ready: list[int] = [peer.fileno(), exited.fileno(), job.stdout.fileno()]
                while (left := deadline - time.monotonic()) > 0:
                    reads, writes, _ = select.select(
                        ready, [job.stdin] if data else [], [], left
                    )
                    if peer.fileno() in reads:
                        raise ConnectionAbortedError
                    if writes:
                        try:
                            data = data[os.write(job.stdin.fileno(), data) :]
                        except BrokenPipeError:
                            data = data[:0]
                        if not data:
                            job.stdin.close()
                    if job.stdout.fileno() in reads:
                        block = os.read(job.stdout.fileno(), 8192)
                        if block:
                            output.extend(block)
                        else:
                            ready.remove(job.stdout.fileno())
                    # Drain the pipe even after process exit, but never wait
                    # forever if a command closes stdout and keeps running.
                    if exited.fileno() in reads:
                        ready.remove(exited.fileno())
                    if len(output) > LIMIT:
                        return 125, output[:LIMIT].decode(
                            errors="replace"
                        ) + "\nOutput limit."
                    if ready == [peer.fileno()]:
                        return job.wait(), output.decode(errors="replace")
            return 124, "Time limit."
        finally:
            job.kill()


def exchange(peer: socket.socket) -> None:
    peer.settimeout(5)
    with peer.makefile("rb") as stream:
        size = stream.read(4)
        length = int.from_bytes(size, "big")
        if len(size) != 4 or not 0 < length <= 65536:
            return
        command = stream.read(length)
        if len(command) != length:
            return
    if b"\0" in command or not command.decode().strip():
        return
    limits()
    status, text = run(peer, command)
    peer.sendall(
        json.dumps({"exit": status, "output": text}, ensure_ascii=False).encode()
    )


def start(client: int, restrict: Filter) -> int:
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(SOCKET)
        os.chown(SOCKET, client, client)
        os.chmod(SOCKET, 0o600)
        listener.listen(1)
        pid = os.fork()
        if pid:
            return os.pidfd_open(pid)
        try:
            # No terminal, model descriptors, home or host paths.
            os.dup2(listener.fileno(), 3)
            listener.detach()
            os.closerange(4, os.sysconf("SC_OPEN_MAX"))
            with open("/dev/null", "r+b") as null:
                for fd in range(3):
                    os.dup2(null.fileno(), fd)
            os.chroot("/lab")
            os.chdir("/work")
            factory(restrict)
            with socket.socket(fileno=3) as service:
                while True:
                    peer, _ = service.accept()
                    with peer:
                        pid = os.fork()
                        if not pid:
                            try:
                                service.close()
                                capabilities(construct=True, active=True)
                                os.unshare(NAMESPACES)
                                capabilities(construct=False, active=False)
                                restrict(socket.AF_UNIX)
                                exchange(peer)
                            finally:
                                os._exit(0)
                        os.waitpid(pid, 0)
        finally:
            os._exit(125)
