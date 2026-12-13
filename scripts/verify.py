#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Check the production kernels with Verus, rejecting partial or empty runs."""

import argparse
import json
import shlex
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DRIVER = "proofs/kernels.rs"
VERSION = "0.2026.11.02.8bf68ee"
# Removing a module or its verification attributes can leave an otherwise green run.
REQUIRED = {
    "kernels::identity::ToolName::is_default_namespace",
    "kernels::selection::ToolPolicy::allows",
    "kernels::selection::ToolPolicy::intersect",
    "kernels::automatic::claim",
    "kernels::index::FrameIndex::from_spans",
    "kernels::index::FrameIndex::push",
    "kernels::index::FrameIndex::locate",
    "kernels::fields::Fields::merge",
    "kernels::fields::Fields::resolve",
    "kernels::fields::Fields::write",
    "kernels::appauth::enabled",
    "kernels::appauth::approval",
    "kernels::cut::plan",
    "kernels::allocation::fill",
    "kernels::attribution::apportion",
    "kernels::attribution::divide",
    "kernels::attribution::scale",
    "kernels::partition::split",
    "kernels::partition::gaps",
    "kernels::gate::Gate::close_if_idle",
    "kernels::gate::Gate::acquire",
    "kernels::gate::Gate::release",
    "kernels::custody::Custody::begin",
    "kernels::custody::Custody::accept",
    "kernels::custody::Custody::release",
    "kernels::custody::Custody::take",
    "kernels::head::advance",
    "kernels::head::Move::plan",
    "kernels::head::observe",
    "kernels::dispatch::Phase::eligible",
    "kernels::dispatch::Phase::blocks_barrier",
    "kernels::dispatch::Phase::retire",
    "kernels::dispatch::Phase::needs_owner",
    "kernels::dispatch::Effect::failed",
    "kernels::dispatch::Ticket::accepts",
    "kernels::dispatch::recover",
    "kernels::offset::project",
}


def dependencies(depfile: Path) -> set[Path]:
    # rustc writes paths relative to its cwd; Cargo's binary depfile uses absolute paths.
    rule = depfile.read_text().splitlines()[0]
    inputs = rule.split(": ", 1)[1]
    return {ROOT / name for name in shlex.split(inputs)}


def verify(binary_deps: Path | None = None) -> None:
    with tempfile.TemporaryDirectory() as work:
        proof_deps = Path(work) / "kernels.d"
        prove(proof_deps)
        if binary_deps is not None:
            modules = dependencies(proof_deps) - {ROOT / DRIVER}
            compiled = dependencies(binary_deps)
            detached = sorted(str(p) for p in modules if p.resolve() not in compiled)
            if not modules or detached:
                sys.exit(f"Proof inputs absent from the binary build: {detached}")
            print(f"All {len(modules)} proof modules occur in the Cargo binary inputs.")


def prove(depfile: Path) -> None:
    try:
        run = subprocess.run(
            [
                "verus",
                "--no-cheating",
                "--output-json",
                "--edition=2024",
                "--crate-type=lib",
                f"--emit=dep-info={depfile}",
                DRIVER,
            ],
            check=False,
            cwd=ROOT,
            stdout=subprocess.PIPE,
            text=True,
        )
    except FileNotFoundError:
        sys.exit("Verus is required. See proofs/README.md.")
    if run.returncode:
        sys.exit(f"Verus failed (exit {run.returncode})")
    report = json.loads(run.stdout)
    tool = report["verus"]
    channel = tomllib.loads((ROOT / "codex-rs/rust-toolchain.toml").read_text())[
        "toolchain"
    ]["channel"]
    if tool["version"] != VERSION or not tool["toolchain"].startswith(f"{channel}-"):
        sys.exit(f"Expected Verus {VERSION} with Rust {channel}. See proofs/README.md.")
    result = report["verification-results"]
    if not (
        result["success"]
        and result["is-verifying-entire-crate"]
        and result["verified"] > 0
        and not result["errors"]
    ):
        sys.exit(f"Incomplete verification: {result}")
    missing = REQUIRED.difference(report["func-details"])
    if missing:
        sys.exit(f"Missing proof targets: {', '.join(sorted(missing))}")
    print(f"Verus {VERSION}: {result['verified']} verified, 0 errors", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--binary-deps", type=Path, help="Cargo dep-info for the built binary"
    )
    verify(parser.parse_args().binary_deps)
