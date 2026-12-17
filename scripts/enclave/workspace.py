"""One command per PID namespace, with only /work shared across calls."""

import json
import os
import resource
import select
import socket
import subprocess
import time
from collections.abc import Callable

LIMIT = 32 << 10
UID = 1004
SOCKET = "/box/run/workspace.sock"


def limits() -> None:
    for kind, value in (
        (resource.RLIMIT_NPROC, 32),
        (resource.RLIMIT_NOFILE, 128),
        (resource.RLIMIT_CPU, 60),
        (resource.RLIMIT_AS, 512 << 20),
        (resource.RLIMIT_FSIZE, 256 << 20),
    ):
        resource.setrlimit(kind, (value, value))


def run(
    peer: socket.socket, command: bytes, drop: Callable[[int], None]
) -> tuple[int, str]:
    # The shell is PID 1. Even a daemonized descendant dies with it.
    os.unshare(os.CLONE_NEWPID | os.CLONE_NEWNET | os.CLONE_NEWIPC)
    drop(UID)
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


def exchange(peer: socket.socket, drop: Callable[[int], None]) -> None:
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
    status, text = run(peer, command, drop)
    peer.sendall(
        json.dumps({"exit": status, "output": text}, ensure_ascii=False).encode()
    )


def start(client: int, drop: Callable[[int], None]) -> int:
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
            with socket.socket(fileno=3) as service:
                while True:
                    peer, _ = service.accept()
                    with peer:
                        pid = os.fork()
                        if not pid:
                            try:
                                service.close()
                                exchange(peer, drop)
                            finally:
                                os._exit(0)
                        os.waitpid(pid, 0)
        finally:
            os._exit(125)
