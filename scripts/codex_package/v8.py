"""Codex-built V8 artifact overrides for package Cargo builds."""

from __future__ import annotations

import hashlib
import os
import shutil
import tempfile
import time
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from urllib.request import urlopen

from .targets import REPO_ROOT, TargetSpec

DOWNLOAD_TIMEOUT_SECS = 120
V8_ARTIFACT_PROFILE = "ptrcomp_sandbox_release"
REGENERATED_BINDINGS: dict[tuple[str, str], str] = {
    (
        "152.2.0",
        "x86_64-unknown-linux-gnu",
    ): "63d6d85dc05dd5c5cdf7e8eb5afe1aa924d09736ef611cbc3ba838553fd4ba90",
}


@dataclass(frozen=True)
class RustyV8ArtifactPair:
    archive: Path
    binding: Path


def resolve_codex_v8_cargo_env(
    spec: TargetSpec,
    *,
    environ: Mapping[str, str] | None = None,
    cache_root: Path | None = None,
) -> dict[str, str]:
    environ = os.environ if environ is None else environ
    if not needs_codex_v8_artifacts(environ):
        return {}

    artifacts = fetch_codex_v8_artifacts(spec, cache_root=cache_root)
    return {
        "RUSTY_V8_ARCHIVE": str(artifacts.archive),
        "RUSTY_V8_SRC_BINDING_PATH": str(artifacts.binding),
    }


def needs_codex_v8_artifacts(environ: Mapping[str, str]) -> bool:
    if environ.get("V8_FROM_SOURCE") in {"true", "1", "yes"}:
        return False

    if environ.get("RUSTY_V8_SKIP_DOWNLOAD") in {"true", "1", "yes"}:
        raise RuntimeError("Unset RUSTY_V8_SKIP_DOWNLOAD to link the selected archive.")

    archive_override = environ.get("RUSTY_V8_ARCHIVE")
    binding_override = environ.get("RUSTY_V8_SRC_BINDING_PATH")
    if archive_override and binding_override:
        return False
    if archive_override or binding_override:
        raise RuntimeError(
            "Cargo package builds need RUSTY_V8_ARCHIVE and RUSTY_V8_SRC_BINDING_PATH set together."
        )

    return True


def fetch_codex_v8_artifacts(
    spec: TargetSpec,
    *,
    version: str | None = None,
    cache_root: Path | None = None,
) -> RustyV8ArtifactPair:
    version = version or resolved_v8_crate_version()
    release_url = (
        f"https://github.com/openai/codex/releases/download/rusty-v8-v{version}"
    )
    # A fresh query avoids cached GitHub redirects with expired signatures.
    query = f"cache_bust={time.time_ns()}"
    target = spec.target
    cache_dir = (cache_root or default_cache_root()) / f"rusty-v8-{version}-{target}"

    if spec.is_windows:
        archive_name = f"rusty_v8_{V8_ARTIFACT_PROFILE}_{target}.lib.gz"
    else:
        archive_name = f"librusty_v8_{V8_ARTIFACT_PROFILE}_{target}.a.gz"
    binding_name = f"src_binding_{V8_ARTIFACT_PROFILE}_{target}.rs"
    checksums_name = f"rusty_v8_{V8_ARTIFACT_PROFILE}_{target}.sha256"

    archive = cache_dir / archive_name
    binding = cache_dir / binding_name
    checksums = cache_dir / checksums_name

    # A cached manifest is sufficient only while it matches this checkout's
    # release pin. Probe without deleting it in case refresh is unavailable.
    cached_manifest_valid = False
    try:
        if not checksums.is_symlink():
            verify_release_checksum_manifest(
                checksums, version=version, remove_invalid=False
            )
            cached_manifest_valid = True
    except (OSError, RuntimeError, ValueError):
        pass
    if not cached_manifest_valid:
        download_file(f"{release_url}/{checksums.name}?{query}", checksums)
        verify_release_checksum_manifest(checksums, version=version)
    expected_checksums = load_checksums(checksums, {archive.name, binding.name})
    ensure_valid_artifact(
        archive,
        expected_checksums[archive_name],
        f"{release_url}/{archive_name}?{query}",
    )
    if checksum := REGENERATED_BINDINGS.get((version, target)):
        binding = REPO_ROOT / "third_party/v8/bindings" / version / binding_name
        if not has_checksum(binding, checksum):
            raise RuntimeError(
                f"Regenerated V8 binding {binding} failed checksum validation."
            )
    else:
        ensure_valid_artifact(
            binding,
            expected_checksums[binding_name],
            f"{release_url}/{binding_name}?{query}",
        )

    return RustyV8ArtifactPair(archive=archive, binding=binding)


def resolved_v8_crate_version() -> str:
    import tomllib

    cargo_lock = tomllib.loads((REPO_ROOT / "codex-rs" / "Cargo.lock").read_text())
    versions = sorted(
        {
            package["version"]
            for package in cargo_lock["package"]
            if package["name"] == "v8"
        }
    )
    if len(versions) != 1:
        raise RuntimeError(
            f"Expected exactly one resolved v8 version, found: {versions}"
        )
    return versions[0]


def default_cache_root() -> Path:
    configured = Path(os.environ.get("XDG_CACHE_HOME", ""))
    root = configured if configured.is_absolute() else Path.home() / ".cache"
    return root / "codex-1337" / "v8"


def verify_release_checksum_manifest(
    checksums_path: Path, *, version: str, remove_invalid: bool = True
) -> None:
    version_suffix = version.replace(".", "_")
    trusted_checksums = (
        REPO_ROOT
        / "third_party"
        / "v8"
        / f"rusty_v8_{version_suffix}_release_manifests.sha256"
    )

    for line in trusted_checksums.read_text(encoding="utf-8").splitlines():
        digest, artifact_name = line.split(maxsplit=1)
        if artifact_name != checksums_path.name:
            continue
        if has_checksum(checksums_path, digest):
            return

        if remove_invalid:
            checksums_path.unlink(missing_ok=True)
        raise RuntimeError(
            f"V8 checksum manifest {checksums_path} does not match its trusted SHA-256."
        )

    raise RuntimeError(
        f"V8 checksum manifest {checksums_path.name} has no trusted SHA-256 for {version}."
    )


def load_checksums(checksums_path: Path, artifact_names: set[str]) -> dict[str, str]:
    checksums: dict[str, str] = {}
    lines = checksums_path.read_text(encoding="utf-8").splitlines()
    if len(lines) != len(artifact_names):
        raise RuntimeError(
            f"Expected {len(artifact_names)} V8 checksums in {checksums_path}, found {len(lines)}."
        )

    for line in lines:
        parts = line.split(maxsplit=1)
        if len(parts) != 2:
            raise RuntimeError(
                f"Invalid V8 checksum line in {checksums_path}: {line!r}"
            )

        digest, artifact_name = parts[0], parts[1].strip()
        if len(digest) != 64 or any(char not in "0123456789abcdef" for char in digest):
            raise RuntimeError(
                f"Invalid V8 checksum digest in {checksums_path}: {digest}"
            )
        if artifact_name not in artifact_names:
            raise RuntimeError(
                f"Unexpected V8 checksum artifact in {checksums_path}: {artifact_name}"
            )
        checksums[artifact_name] = digest

    if checksums.keys() != artifact_names:
        raise RuntimeError(
            f"V8 checksum manifest {checksums_path} does not cover {artifact_names}."
        )
    return checksums


def ensure_valid_artifact(artifact: Path, checksum: str, url: str) -> None:
    if has_checksum(artifact, checksum):
        return

    download_file(url, artifact)
    if has_checksum(artifact, checksum):
        return

    artifact.unlink(missing_ok=True)
    raise RuntimeError(
        f"Codex-built V8 artifact {artifact} failed checksum validation."
    )


def has_checksum(path: Path, expected: str) -> bool:
    if not path.is_file():
        return False

    digest = hashlib.sha256()
    with path.open("rb") as artifact:
        for chunk in iter(lambda: artifact.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest() == expected


def download_file(url: str, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    # Builds share the cache: never unlink another downloader's temporary file.
    with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as output:
        temp_path = Path(output.name)
        try:
            with urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECS) as response:
                shutil.copyfileobj(response, output)
            output.close()
            temp_path.replace(dest)
        finally:
            temp_path.unlink(missing_ok=True)
