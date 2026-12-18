"""An interrupted or corrupted release must never displace the working laptop bundle."""

import hashlib
import os
import platform
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent


class PullTest(unittest.TestCase):
    def test_only_complete_published_releases_become_current(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            publisher = base / "build disk"
            source = publisher / "codex-1337/distributions"
            client = base / "laptop"
            fake_bin = base / "commands"
            fake_bin.mkdir()
            fake = fake_bin / "ssh"
            fake.write_text(
                "#!/usr/bin/env python3\n"
                "import os, pathlib, sys\n"
                "args = sys.argv[sys.argv.index(os.environ['EXPECTED_ALIAS']) + 1:]\n"
                "if args[0] == 'rsync': os.execvp('rsync', args)\n"
                "assert len(args) == 1 and args[0].startswith('set -eu; cd -P')\n"
                "os.execle('/bin/sh','sh','-c',args[0],os.environ | {'XDG_DATA_HOME':os.environ['PUBLISHER']})\n"
            )
            fake.chmod(0o755)
            env = os.environ | {
                "PATH": f"{fake_bin}:{os.environ['PATH']}",
                "HOME": str(client),
                "XDG_DATA_HOME": str(client / "data"),
                "CODEX_INSTALL_ROOT": str(client),
                "PUBLISHER": str(publisher),
                "EXPECTED_ALIAS": "build.example",
            }
            env.pop("CODEX_PULL_HOST", None)
            self.assertEqual(platform.system(), "Linux")

            def publish(digit: str) -> Path:
                name = f"codex-1.2.3-1337-{digit * 12}"
                bundle = source / name
                (bundle / "bin").mkdir(parents=True)
                (bundle / "libexec").mkdir()
                binary = bundle / "bin/codex"
                binary.write_text("#!/bin/sh\necho codex-cli 1.2.3-1337\n")
                binary.chmod(0o755)
                for helper in ("codex-code-mode-host", "codex-wrangler-bridge"):
                    shutil.copy2(binary, bundle / "bin" / helper)
                shutil.copy2(SCRIPTS / "codex-pull", bundle / "bin")
                shutil.copy2(SCRIPTS / "local_integration.py", bundle / "libexec")
                (bundle / "distribution").write_text(
                    f"codex_version=1.2.3\nsource_commit={digit * 40}\ntui_revision={digit}\n"
                )
                files = sorted(p for p in bundle.rglob("*") if p.is_file())
                (bundle / "SHA256SUMS").write_text(
                    "".join(
                        f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(bundle)}\n"
                        for p in files
                    )
                )
                current = source / "current"
                current.unlink(missing_ok=True)
                current.symlink_to(name)
                return bundle

            def run(
                launcher: Path, *args: str, check: bool = True
            ) -> subprocess.CompletedProcess[str]:
                return subprocess.run(
                    [launcher, *args],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=check,
                )

            first = publish("1")
            bootstrap = SCRIPTS / "codex-pull"
            self.assertIn("CODEX_PULL_HOST", run(bootstrap, check=False).stderr)
            env["CODEX_PULL_HOST"] = "other"
            for alias in ["", "-bad", "host:path", "user@host", "with space"]:
                self.assertEqual(run(bootstrap, "--", alias, check=False).returncode, 2)
            self.assertFalse(client.exists())
            run(bootstrap, "build.example")
            env["CODEX_PULL_HOST"] = env["EXPECTED_ALIAS"] = "other"
            current = client / "data/codex-1337/distributions/current"
            updater = client / "bin/codex-pull"
            self.assertEqual(current.readlink().name, first.name)
            second = publish("2")
            exe = second / "bin/codex"
            original = exe.read_bytes()
            exe.write_bytes(b"broken")
            self.assertNotEqual(run(updater, check=False).returncode, 0)
            self.assertEqual(current.readlink().name, first.name)
            self.assertEqual(
                run(client / "bin/codex").stdout.strip(), "codex-cli 1.2.3-1337"
            )
            exe.write_bytes(original)
            run(updater)
            self.assertEqual(current.readlink().name, second.name)
            self.assertTrue((current.parent / first.name).is_dir())
            inode = current.lstat().st_ino
            launcher = client / "bin/codex"
            launcher.chmod(0o644)
            run(updater)
            self.assertEqual(current.lstat().st_ino, inode)
            self.assertEqual(run(launcher).stdout.strip(), "codex-cli 1.2.3-1337")
