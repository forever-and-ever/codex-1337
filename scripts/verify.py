#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
# ///
"""Prove the production kernels. Require an actual labelled obligation on each target."""

import argparse
import json
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "de8ca4c3668950dff442bdaf203f70030135b74a"
TRANSLATE = {"arithmetic": ("attribution::scale",)}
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
        "partition::gaps",
        "partition::split",
    },
    "kernels": {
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
        "dispatch::Effect::failed",
        "dispatch::Phase::blocks_barrier",
        "dispatch::Phase::eligible",
        "dispatch::Phase::needs_owner",
        "dispatch::Phase::retire",
        "dispatch::Ticket::accepts",
        "dispatch::destination",
        "dispatch::recover",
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
    },
}


def dependencies(depfile: Path) -> set[Path]:
    # rustc writes paths relative to its cwd; Cargo's binary depfile uses absolute paths.
    rule = depfile.read_text().splitlines()[0]
    return {(ROOT / name).resolve() for name in shlex.split(rule.split(": ", 1)[1])}


# This is a source convention, not a substitute for translation checking.
# Keep conditional execution out of kernels, even on types the MIR pass cannot lower.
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


def verify(binary_deps: Path | None = None, *, only: str | None = None) -> None:
    if binary_deps and only:
        sys.exit("A release requires every proof driver.")
    with tempfile.TemporaryDirectory() as work:
        modules: set[Path] = set()
        for driver in [only] if only else REQUIRED:
            depfile = Path(work) / f"{driver}.d"
            prove(driver, depfile)
            sources = dependencies(depfile) - {ROOT / f"proofs/{driver}.rs"}
            if not sources:
                sys.exit(f"No production inputs in {driver}")
            check_sources(sources)
            modules.update(sources)
        if binary_deps:
            check_build(modules, binary_deps)


def check_build(modules: set[Path], directory: Path) -> None:
    cli = modules
    bridge = {
        p
        for p in cli
        if p.relative_to(ROOT / "codex-rs").parts[0] not in {"tui", "app-server"}
    }
    host = {
        p
        for p in cli
        if p.relative_to(ROOT / "codex-rs")
        .as_posix()
        .startswith(("protocol/", "utils/output-truncation/", "utils/string/"))
    }
    for binary, required in (
        ("codex", cli),
        ("codex-wrangler-bridge", bridge),
        ("codex-code-mode-host", host),
    ):
        actual = dependencies(directory / f"{binary}.d") & modules
        if actual != required:
            sys.exit(f"{binary}: proof input mismatch: {sorted(actual ^ required)}")
        print(f"{binary}: {len(required)} proof inputs match Cargo.")


def prove(driver: str, depfile: Path) -> None:
    translations = TRANSLATE.get(driver, ())
    flags = []
    if translations:
        # Match the optimizer level of workspace crates in the installed build.
        profile = tomllib.loads((ROOT / "codex-rs/Cargo.toml").read_text())["profile"]
        flags.extend(
            ["--check-plain", "-C", f"opt-level={profile['local']['opt-level']}"]
        )
        for target in translations:
            flags.extend(["--check-translation", target])
    try:
        run = subprocess.run(
            [
                "verus-1337",
                "--no-cheating",
                "--output-json",
                "--edition=2024",
                "--crate-type=lib",
                # dep-info alone exits before rustc builds the MIR.
                f"--emit=dep-info={depfile},metadata={depfile.with_suffix('.rmeta')}",
                *flags,
                f"proofs/{driver}.rs",
            ],
            check=False,
            cwd=ROOT,
            stdout=subprocess.PIPE,
            text=True,
        )
    except FileNotFoundError:
        sys.exit("verus-1337 is required. See proofs/README.md.")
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
            f"Expected verus-1337 {COMMIT} on Rust {channel}. See proofs/README.md."
        )
    result = report["verification-results"]
    if not (
        result["success"]
        and result["is-verifying-entire-crate"]
        and result["verified"] > 0
        and not result["errors"]
        and result.get("mir-checks", 0) == 2 * len(translations)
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
        f"{driver}: {result['verified']} verified, {len(obligations)} labelled targets, "
        f"{2 * len(translations)} MIR checks, 0 errors",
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
    args = parser.parse_args()
    verify(args.binary_deps, only=args.only)
