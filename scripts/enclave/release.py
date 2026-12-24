"""Admit one signed production client pair before vault unlock."""

import fcntl
import hashlib
import json
import os
import pwd
import re
import stat
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO, Self

ROOT = Path(__file__).resolve().parent
CLIENTS = ("codex", "codex-web-reader")
SCRIPTS = (
    "login.py",
    "unlock.py",
    "admin.py",
    "provision.py",
    "activate.py",
    "workspace.py",
    "window.py",
    "settings.py",
    "session.py",
    "inference.py",
    "screen.py",
    "review.py",
    "acquire.py",
    "release.py",
    "terminal.toml",
)
FEED = "updates.json"
KEYRING = "publisher.gpg"
RECORD = "libexec/enclave.json"
SIGNATURE = "libexec/enclave.sig"
PURPOSE = "codex-enclave/clients/1"
SEALS = fcntl.F_SEAL_WRITE | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL
VERSION = re.compile(
    r"codex_version=[a-zA-Z0-9.+_-]{1,80}\nsource_commit=([0-9a-f]{40})\ntui_revision=([0-9]{1,19})\n"
)


def digest(path: Path) -> str:
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def policy(root: Path) -> str:
    return hashlib.sha256(
        b"".join(
            name.encode("ascii") + b"\0" + bytes.fromhex(digest(root / name))
            for name in sorted(SCRIPTS)
        )
    ).hexdigest()


def revision(distribution: str) -> int:
    match = VERSION.fullmatch(distribution)
    if not match:
        raise ValueError("Expected a production distribution")
    return int(match[2])


class UpdateRequired(ValueError):
    """Signed build needs a different administrator package."""


@dataclass(frozen=True, slots=True)
class Publisher:
    distributions: Path
    signer: Path
    fingerprint: str

    @classmethod
    def parse(cls, config: dict[str, str]) -> Self:
        value = cls(
            Path(config["distributions"]), Path(config["signer"]), config["fingerprint"]
        )
        if (
            not value.distributions.is_absolute()
            or not value.signer.is_absolute()
            or not re.fullmatch("[0-9A-F]{40}", value.fingerprint)
        ):
            raise ValueError(
                "Expected absolute paths and a full OpenPGP signing fingerprint"
            )
        return value

    def keyring(self, path: Path) -> None:
        key = subprocess.check_output(
            [
                self.signer,
                "--batch",
                "--export-options",
                "export-minimal",
                "--export",
                self.fingerprint + "!",
            ],
            timeout=25,
        )
        if not key:
            raise ValueError("Enclave signing key unavailable")
        path.write_bytes(key)


def regular(path: Path, limit: int) -> BinaryIO:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY)
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit:
        os.close(fd)
        raise ValueError("Invalid release file")
    return os.fdopen(fd, "rb")


def authenticate(bundle: Path, keyring: Path, fingerprint: str) -> dict[str, str]:
    # Verify the very bytes we parse. Do not reopen the publisher's manifest.
    with (
        regular(bundle / RECORD, 2048) as source,
        regular(bundle / SIGNATURE, 16384) as signature,
    ):
        data = source.read(2049)
        result = subprocess.run(
            [
                "/usr/bin/gpgv",
                "--keyring",
                keyring,
                "--status-fd",
                "1",
                "--weak-digest",
                "SHA1",
                "--",
                f"/proc/self/fd/{signature.fileno()}",
                "-",
            ],
            input=data,
            pass_fds=(signature.fileno(),),
            env={},
            cwd="/",
            timeout=8,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            check=True,
        )
    valid = [
        line.split()[2]
        for line in result.stdout.splitlines()
        if line.startswith(b"[GNUPG:] VALIDSIG ")
    ]
    if valid != [fingerprint.encode("ascii")]:
        raise ValueError("Unexpected signing key")
    record = json.loads(data)
    if (
        not isinstance(record, dict)
        or record.get("purpose") != PURPOSE
        or set(record) != {"purpose", "distribution", "policy", *CLIENTS}
    ):
        raise ValueError("Unexpected release format")
    revision(record["distribution"])
    return record


def publish(profile: Path, bundle: Path) -> None:
    if not profile.is_file():
        return
    config = tomllib.loads(profile.read_text()).get("updates")
    if config is None:
        return
    publisher = Publisher.parse(config)
    if bundle.parent.parent != publisher.distributions:
        raise ValueError("Wrong production publication path")
    distribution = (bundle / "distribution").read_text()
    revision(distribution)
    record = {
        "purpose": PURPOSE,
        "distribution": distribution,
        "policy": policy(ROOT),
        **{name: digest(bundle / "bin" / name) for name in CLIENTS},
    }
    data = json.dumps(record, sort_keys=True).encode("ascii")
    signed = subprocess.run(
        [
            publisher.signer,
            "--batch",
            "--quiet",
            "--default-key",
            publisher.fingerprint + "!",
            "--detach-sign",
            "--output",
            "-",
            "-",
        ],
        input=data,
        stdout=subprocess.PIPE,
        check=True,
        timeout=25,
    )
    for path, content in ((RECORD, data), (SIGNATURE, signed.stdout)):
        with (bundle / path).open("xb") as output:
            output.write(content)
            os.fchmod(output.fileno(), 0o644)
    with tempfile.TemporaryDirectory(dir=bundle.parent) as tmp:
        keyring = Path(tmp) / KEYRING
        publisher.keyring(keyring)
        if authenticate(bundle, keyring, publisher.fingerprint) != record:
            raise ValueError("Release changed while signing")


def enroll(config: dict[str, str], client: Path, package: Path) -> None:
    publisher = Publisher.parse(config)
    bundle = client.resolve(strict=True).parent.parent
    if bundle.parent != publisher.distributions.resolve(strict=True):
        raise ValueError("Enroll from the configured production distribution")
    publisher.keyring(package / KEYRING)
    record = authenticate(bundle, package / KEYRING, publisher.fingerprint)
    if policy(package) != record["policy"] or any(
        digest(package / name) != record[name] for name in CLIENTS
    ):
        raise ValueError("Build and prepare the enclave from the same checkout")
    (package / "distribution").write_text(record["distribution"])
    (package / FEED).write_text(
        json.dumps(
            {
                "distributions": str(publisher.distributions),
                "fingerprint": publisher.fingerprint,
                "policy": record["policy"],
            }
        )
    )


def seal(fd: int) -> None:
    fcntl.fcntl(fd, fcntl.F_ADD_SEALS, SEALS)
    os.lseek(fd, 0, os.SEEK_SET)


def capture(root: Path, descriptors: tuple[int, ...]) -> None:
    """Unprivileged, before decryption. Place only the two clients and build label in RAM."""
    feed = json.loads((root / FEED).read_bytes())
    # Open current once. Reading through this directory descriptor survives a new publication.
    directory = os.open(
        Path(feed["distributions"]) / "current", os.O_DIRECTORY | os.O_PATH
    )
    try:
        bundle = Path(f"/proc/self/fd/{directory}")
        record = authenticate(bundle, root / KEYRING, feed["fingerprint"])
        if record["policy"] != feed["policy"]:
            raise UpdateRequired("Enclave package update required")
        if revision(record["distribution"]) < revision(
            (root / "distribution").read_text()
        ):
            raise ValueError("Client older than enrolled release")
        for name, fd in zip(CLIENTS, descriptors[:-1], strict=True):
            with (
                regular(bundle / "bin" / name, 512 << 20) as src,
                os.fdopen(fd, "wb", closefd=False) as out,
            ):
                size = os.fstat(src.fileno()).st_size
                while size:
                    block = src.read(min(size, 1 << 20))
                    if not block:
                        raise ValueError("Incomplete client")
                    out.write(block)
                    size -= len(block)
            seal(fd)
            with os.fdopen(fd, "rb", closefd=False) as frozen:
                if hashlib.file_digest(frozen, "sha256").hexdigest() != record[name]:
                    raise ValueError("Client digest mismatch")
            os.lseek(fd, 0, os.SEEK_SET)
        with os.fdopen(descriptors[-1], "wb", closefd=False) as out:
            out.write(record["distribution"].encode("ascii"))
        seal(descriptors[-1])
    finally:
        os.close(directory)


@dataclass(frozen=True, slots=True)
class Snapshot:
    client: int
    reader: int
    distribution: int

    def close(self) -> None:
        for fd in (self.client, self.reader, self.distribution):
            os.close(fd)


def select(root: Path, entry: pwd.struct_passwd) -> Snapshot | None:
    """Select at login. Maintenance calls verify directly to refuse a broken enrollment."""
    try:
        return verify(root, entry)
    except UpdateRequired:
        print(
            "Using the installed client. Update the enclave administrator package.",
            flush=True,
        )
    except (subprocess.SubprocessError, ValueError, OSError):
        print("Using the installed client. Check the signed local release.", flush=True)
    return None


def verify(root: Path, entry: pwd.struct_passwd) -> Snapshot | None:
    if not (root / FEED).is_file():
        return None
    # No user-controlled paths, signatures or executable bytes are parsed as root.
    fds = []
    try:
        for name in (*CLIENTS, "distribution"):
            fds.append(os.memfd_create(name, os.MFD_ALLOW_SEALING | os.MFD_CLOEXEC))
        result = subprocess.run(
            [
                "/usr/bin/python3",
                "-ISB",
                root / "release.py",
                "capture",
                *map(str, fds),
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            user=entry.pw_uid,
            group=entry.pw_gid,
            extra_groups=[],
            cwd="/",
            env={},
            pass_fds=fds,
            timeout=20,
            check=False,
        )
        if result.returncode == os.EX_CONFIG:
            raise UpdateRequired("Enclave package update required")
        result.check_returncode()
        if not all(fcntl.fcntl(fd, fcntl.F_GET_SEALS) & SEALS == SEALS for fd in fds):
            raise ValueError("Unsealed client")
        return Snapshot(*fds)
    except BaseException:
        for fd in fds:
            os.close(fd)
        raise


if __name__ == "__main__":
    if not os.getuid() or os.getuid() != os.geteuid():
        sys.exit("Run as an unprivileged account.")
    match sys.argv[1:]:
        case ["publish", profile, bundle]:
            publish(Path(profile), Path(bundle))
        case ["capture", client, reader, distribution]:
            try:
                capture(ROOT, (int(client), int(reader), int(distribution)))
            except UpdateRequired:
                sys.exit(os.EX_CONFIG)
        case _:
            sys.exit("Expected publish or capture.")
