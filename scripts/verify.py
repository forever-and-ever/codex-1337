#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Prove the production kernels. Require an actual labelled obligation on each target."""

import argparse
import hashlib
import json
import mmap
import os
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "c2ee7483d80a0141c54b29955b53c1b4f8774bf6"
KEY_VIEW = ROOT / "proofs/key_view.rs"
KEY_VIEW_SHA256 = "0b9c8c9132d13331d68e911e6ab19922fb53eec7fff6f823e4e7fa3dfa9f9fa2"
REQUIRED = {
    "arithmetic": {
        "allocation::append_group",
        "allocation::cap",
        "allocation::certify",
        "allocation::fill",
        "attribution::Baseline::extended_by",
        "attribution::Measurement::admitted",
        "attribution::Measurement::bill",
        "attribution::apportion",
        "attribution::divide",
        "attribution::measure",
        "attribution::scale",
        "cut::plan",
        "offset::project",
        "router_window::partition",
        "partition::gaps",
        "partition::split",
    },
    "kernels": {
        "host_access::advance",
        "host_access::cut",
        "host_access::install",
        "host_access::join",
        "host_access::release",
        "host_access::writable",
        "access::FileSystemAccessMode::admits_grant",
        "access::FileSystemAccessMode::restriction_on",
        "app_binding::for_tool",
        "appauth::approval",
        "appauth::enabled",
        "appauth::setting",
        "audience::Audience::accepts",
        "audience::Audience::disconnect",
        "audience::Audience::replay",
        "authority::Grant::redeem",
        "authority::Grant::registration",
        "authority::issue",
        "automatic::claim",
        "barrier::Stage::register",
        "barrier::Work::apply",
        "barrier::Work::finish",
        "barrier::empty",
        "calls::Calls::merge",
        "cohort::Member::next",
        "cohort::Member::step",
        "consent::route",
        "custody::Custody::begin",
        "custody::Custody::confirm",
        "custody::Custody::recovery",
        "custody::Custody::release",
        "custody::Custody::take",
        "custody::Custody::withdraw",
        "delivery::Dispatch::capture",
        "delivery::Queued::blocks_autosend",
        "delivery::Queued::confirmed",
        "delivery::Queued::prepend",
        "delivery::reconcile",
        "disclosure::Attempt::commit",
        "disclosure::Envelope::admits",
        "disclosure::Envelope::prepare",
        "disclosure::Envelope::reader",
        "disclosure::Envelope::restrict",
        "disclosure::connected",
        "disclosure::offline",
        "dispatch::Effect::failed",
        "dispatch::Phase::blocks_barrier",
        "dispatch::Phase::eligible",
        "dispatch::Phase::needs_owner",
        "dispatch::Phase::retire",
        "dispatch::Ticket::accepts",
        "dispatch::destination",
        "dispatch::recover",
        "draft::Phase::begin",
        "draft::Phase::lookup",
        "draft::Phase::submit",
        "fields::Fields::merge",
        "fields::Fields::resolve",
        "fields::Fields::write",
        "gate::Gate::acquire",
        "gate::Gate::close_if_idle",
        "gate::Gate::poll",
        "gate::Gate::release",
        "gate::Gate::signal",
        "grants::Grants::get",
        "grants::Grants::publish",
        "grants::destination",
        "handoff::Handoff::admit",
        "handoff::Handoff::checkpoint",
        "handoff::Handoff::fail",
        "handoff::Handoff::ready",
        "handoff::Handoff::reject",
        "handoff::Handoff::retry",
        "head::Move::plan",
        "head::advance",
        "head::observe",
        "identity::ToolName::canonical_namespace",
        "identity::ToolName::is_default_namespace",
        "identity::ToolName::same_identity",
        "identity::ToolName::with_default_namespace",
        "inbox::Origin::recognize",
        "index::FrameIndex::from_spans",
        "index::FrameIndex::locate",
        "index::FrameIndex::push",
        "mail_order::Prefix::replay",
        "projection::include_answer",
        "projection::window",
        "queue_order::Reorder::next",
        "queue_order::plan",
        "receipt::QueueReceipts::admitted",
        "receipt::QueueReceipts::get",
        "receipt::QueueReceipts::record",
        "removal::Removal::recover",
        "removal::begin",
        "removal::claim",
        "reply_book::claim",
        "reply_book::register",
        "retry::plan",
        "selection::ToolPolicy::allows",
        "selection::ToolPolicy::dynamic_tools_only",
        "selection::ToolPolicy::excludes_all",
        "selection::ToolPolicy::intersect",
        "selection::ToolPolicy::registration_key",
        "selection::ToolPolicy::restrict_startup",
        "slots::Slot::bind",
        "slots::claim",
        "slots::park",
        "tool_policy::ToolPolicyCeiling::confirmed_by",
        "versions::ThreadBranchSplit::position",
        "versions::ThreadBranchSplit::relative",
        "visibility::project",
    },
}


def dependencies(depfile: Path) -> set[Path]:
    # rustc writes paths relative to its cwd; Cargo's binary depfile uses absolute paths.
    rule = depfile.read_text().splitlines()[0]
    return {(ROOT / name).resolve() for name in shlex.split(rule.split(": ", 1)[1])}


# Permit proof wiring, not conditional execution. This is not an erasure proof.
GHOST = re.compile(
    r"#\s*\[\s*cfg\s*\(\s*verus_keep_ghost\s*\)\s*\]\s*(?=use\b|(?:verus|proof|proof_decl)!)"
    r"|#\s*\[\s*cfg\s*\(\s*not\s*\(\s*verus_keep_ghost\s*\)\s*\)\s*\]\s*(?=use\b)"
    r"|#\s*\[\s*cfg_attr\s*\(\s*verus_keep_ghost\s*,\s*(?=verus_(?:verify|spec)\b)"
    r"|#\s*\[\s*cfg_attr\s*\(\s*not\s*\(\s*verus_keep_ghost\s*\)\s*,\s*"
    r"(?=derive\b|default\b|expect\b|serde\b|ts\b)"
)


def check_sources(sources: set[Path]) -> None:
    for source in sources:
        if not source.is_relative_to(ROOT / "codex-rs"):
            sys.exit(f"Non-production proof input: {source}")
        if "verus_keep_ghost" in GHOST.sub("", source.read_text()):
            sys.exit(
                f"Unexpected verus_keep_ghost selection: {source.relative_to(ROOT)}"
            )


def verify(
    binary_deps: Path | None = None, *, only: str | None = None, lands: bool = False
) -> None:
    if not (ROOT / "semantics.md").read_text(encoding="utf-8").strip():
        sys.exit("Expected a nonempty semantics.md at the project root")
    if any(os.getenv(k) for k in ("VERUS_Z3_PATH", "VERUS_EXTRA_ARGS", "VERUS_ROOT")):
        sys.exit("Use the pinned Verus release without overrides.")
    if binary_deps and only:
        sys.exit("A release requires every proof driver.")
    with tempfile.TemporaryDirectory() as work:
        modules: set[Path] = set()
        for driver in [only] if only else REQUIRED:
            depfile = Path(work) / f"{driver}.d"
            source = ROOT / f"proofs/{driver}.rs"
            inputs = {source}
            if driver == "kernels":
                if hashlib.sha256(KEY_VIEW.read_bytes()).hexdigest() != KEY_VIEW_SHA256:
                    sys.exit(
                        "Proof companion differs from the pinned source. See proofs/README.md."
                    )
                inputs.add(KEY_VIEW)
            prove(source, depfile)
            sources = dependencies(depfile)
            if not inputs <= sources:
                sys.exit(f"Missing proof inputs: {inputs - sources}")
            sources -= inputs
            if not sources:
                sys.exit(f"No production inputs in {driver}")
            check_sources(sources)
            modules.update(sources)
        if binary_deps:
            check_build(modules, binary_deps, lands=lands)


def check_paths(executable: Path, directory: Path) -> None:
    roots = {"home": Path.home(), "checkout": ROOT, "target": directory.parent}
    cargo = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    roots.update(registry=cargo / "registry", git=cargo / "git")
    for key in ("CARGO_HOME", "RUSTUP_HOME", "CARGO_BUILD_BUILD_DIR"):
        if os.environ.get(key):
            roots[key] = Path(os.environ[key])
    with (
        executable.open("rb") as handle,
        mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as data,
    ):
        for label, path in roots.items():
            for root in {path.absolute(), path.resolve()}:
                if root != root.parent and data.find(os.fsencode(root) + b"/") >= 0:
                    sys.exit(f"{executable.name} embeds the build {label} path.")


def check_build(modules: set[Path], directory: Path, *, lands: bool) -> None:
    # Keep role boundaries independent of the binaries' actual depfiles.
    def within(*crates: str) -> set[Path]:
        prefixes = tuple(f"{crate}/" for crate in crates)
        return {
            path
            for path in modules
            if path.relative_to(ROOT / "codex-rs").as_posix().startswith(prefixes)
        }

    shared = within("http-client", "protocol", "utils/string")
    roles = {
        "codex": modules,
        "codex-code-mode-host": shared | within("utils/output-truncation"),
    }
    if lands:
        roles["codex-land"] = modules - within("app-server")
        roles["codex-land-server"] = modules - within("tui")
        roles["codex-land-grants"] = shared | within("config")
    for binary, required in roles.items():
        check_paths(directory / binary, directory)
        actual = dependencies(directory / f"{binary}.d") & modules
        if actual != required:
            sys.exit(f"{binary}: proof input mismatch: {sorted(actual ^ required)}")
        print(f"{binary}: {len(required)} proof inputs match Cargo.")


def prove(source: Path, depfile: Path) -> None:
    driver = source.stem
    try:
        run = subprocess.run(
            [
                "verus",
                "--no-cheating",
                "--output-json",
                "--edition=2024",
                "--crate-type=lib",
                f"--emit=dep-info={depfile},metadata={depfile.with_suffix('.rmeta')}",
                source,
            ],
            check=False,
            cwd=ROOT,
            stdout=subprocess.PIPE,
            text=True,
        )
    except FileNotFoundError:
        sys.exit("verus is required. See proofs/README.md.")
    if run.returncode:
        sys.exit(f"Verus failed on {driver} (exit {run.returncode})")
    report = json.loads(run.stdout)
    tool = report["verus"]
    channel = tomllib.loads((ROOT / "codex-rs/rust-toolchain.toml").read_text())[
        "toolchain"
    ]["channel"]
    if (
        tool["commit"] != COMMIT
        or tool["profile"] != "release"
        or not tool["toolchain"].startswith(f"{channel}-")
        or tool["version"].endswith(".dirty")
    ):
        sys.exit(
            f"Expected upstream Verus {COMMIT} on Rust {channel}. See proofs/README.md."
        )
    result = report["verification-results"]
    if not (
        result["success"]
        and result["is-verifying-entire-crate"]
        and result["verified"] > 0
        and not result["errors"]
    ):
        sys.exit(f"Incomplete verification: {result}")
    obligations = {
        symbol.removeprefix(f"{driver}::")
        for symbol, details in report["func-details"].items()
        if symbol.startswith(f"{driver}::") and details["obligation_proof_notes"]
    }
    if obligations != REQUIRED[driver]:
        sys.exit(
            f"{driver}: labelled obligations changed: {sorted(REQUIRED[driver] ^ obligations)}"
        )
    print(
        f"{driver}: {result['verified']} verified, {len(obligations)} labelled targets, 0 errors",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--only", choices=REQUIRED, help="Verify one self-contained proof root"
    )
    parser.add_argument(
        "--binary-deps", type=Path, help="Fresh Cargo profile directory"
    )
    parser.add_argument(
        "--lands", action="store_true", help="Include managed land binaries"
    )
    args = parser.parse_args()
    if args.lands and args.binary_deps is None:
        parser.error("--lands requires --binary-deps")
    verify(args.binary_deps, only=args.only, lands=args.lands)
