"""Exercise the actual local publisher and admission boundary with a throwaway key."""

import contextlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import release


@contextlib.contextmanager
def capture(package: Path):
    with contextlib.ExitStack() as stack:
        fds = []
        for name in (*release.CLIENTS, "distribution"):
            fd = os.memfd_create(name, os.MFD_ALLOW_SEALING)
            stack.callback(os.close, fd)
            fds.append(fd)
        release.capture(package, tuple(fds))
        yield release.Snapshot(*fds)


@unittest.skipUnless(shutil.which("gpg") and shutil.which("gpgv"), "requires GnuPG")
class EnclaveRelease(unittest.TestCase):
    def test_login_gets_one_intact_signed_build_or_neither_binary(self) -> None:
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        home = root / "key"
        home.mkdir(mode=0o700)
        self.enterContext(patch.dict(os.environ, {"GNUPGHOME": str(home)}))
        self.addCleanup(
            subprocess.run,
            ["gpgconf", "--homedir", home, "--kill", "gpg-agent"],
            check=True,
        )
        subprocess.run(
            [
                "gpg",
                "--batch",
                "--pinentry-mode",
                "loopback",
                "--passphrase",
                "",
                "--quick-generate-key",
                "Offline test <test@example.invalid>",
                "ed25519",
                "sign",
                "1d",
            ],
            check=True,
            stderr=subprocess.PIPE,
        )
        keys = subprocess.check_output(
            ["gpg", "--with-colons", "--list-keys"], stderr=subprocess.DEVNULL
        )
        fingerprint = next(
            line.split(":")[9]
            for line in keys.decode().splitlines()
            if line.startswith("fpr:")
        )
        feed = root / "distributions"
        profile = root / "host.toml"
        signer = shutil.which("gpg")
        profile.write_text(
            f'[updates]\ndistributions="{feed}"\nsigner="{signer}"\nfingerprint="{fingerprint}"\n'
        )

        def publish(version: int) -> Path:
            stage = feed / ".stage" / "package"
            (stage / "bin").mkdir(parents=True)
            (stage / "libexec").mkdir()
            for name in release.CLIENTS:
                (stage / "bin" / name).write_text(f"{name}-{version}")
            (stage / "distribution").write_text(
                f"codex_version=1\nsource_commit={version:040x}\ntui_revision={version}\n"
            )
            release.publish(profile, stage)
            bundle = stage.rename(feed / str(version))
            (feed / "next").symlink_to(bundle)
            (feed / "next").replace(feed / "current")
            return bundle

        first = publish(10)
        package = root / "installed"
        package.mkdir()
        for name in release.SCRIPTS:
            shutil.copyfile(release.ROOT / name, package / name)
        for name in release.CLIENTS:
            shutil.copyfile(first / "bin" / name, package / name)
        release.enroll(
            {"distributions": str(feed), "signer": signer, "fingerprint": fingerprint},
            first / "bin/codex",
            package,
        )
        with capture(package) as old:
            second = publish(11)
            shutil.rmtree(first)
            with capture(package) as new:
                for version, pair in [(10, old), (11, new)]:
                    self.assertEqual(
                        os.read(pair.client, 128), f"codex-{version}".encode()
                    )
                    self.assertEqual(
                        os.read(pair.reader, 128),
                        f"codex-web-reader-{version}".encode(),
                    )
                    self.assertEqual(
                        release.revision(os.read(pair.distribution, 512).decode()),
                        version,
                    )
                    with self.assertRaises(PermissionError):
                        os.write(pair.reader, b"changed")

        reader = second / "bin/codex-web-reader"
        reader.write_bytes(b"codex-web-reader-10")
        with self.assertRaisesRegex(ValueError, "digest"), capture(package):
            self.fail("mixed clients")
        reader.write_bytes(b"codex-web-reader-11")
        record = second / release.RECORD
        record.write_bytes(
            record.read_bytes().replace(b"tui_revision=11", b"tui_revision=12")
        )
        with self.assertRaises(subprocess.CalledProcessError), capture(package):
            self.fail("changed signed record")
        publish(9)
        with self.assertRaisesRegex(ValueError, "older"), capture(package):
            self.fail("older than the installed pair")
        with patch.object(release, "ROOT", package):
            (package / "session.py").write_text("# different supervisor\n")
            publish(12)
        with self.assertRaisesRegex(ValueError, "package update"), capture(package):
            self.fail("unreviewed supervisor change")
