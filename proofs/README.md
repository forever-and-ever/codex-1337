# One implementation, two compilers

`just verify` runs Verus on the [same Rust modules](kernels.rs) Cargo builds. No model requests, Cargo rebuild or network access. The [fork lint gate](../scripts/check_fork_lints.py) runs it before Clippy. For a fresh bundle, `scripts/install-local` also checks that every module imported by the proof driver appears in Cargo's dependency file for the actual `codex` binary. This catches modules left behind by a move or upstream merge; inclusion alone does not prove reachability.

## What the proofs cover

- **[Tool selection](../codex-rs/ext/extension-api/src/tool_policy/selection.rs).** For any two policies and any structured tool name, the intersection permits the name iff both inputs do. Missing, empty and `functions` namespaces are equivalent. No other namespace collapses; punctuation in a local name stays local. An absent allowlist permits all tools, an empty one none. Sandbox and unified-exec requirements accumulate; additional permission arguments require both policies.
- **[Conversation history](../codex-rs/rollout/src/framed/index.rs).** The frame index accepts exactly the sequences of logical byte ranges that start at zero, join without gaps or overlaps and fit in `u64`. Extending it preserves this invariant or leaves the index untouched. Each search step at least halves the remaining interval. Lookup returns an indexed frame containing the requested byte iff it is in the closed prefix. Zero-length frames, an empty history and end-of-file are included.
- **[Automatic resets](../codex-rs/app-server/src/request_processors/account_processor/weekly_reset/automatic.rs).** Given one account's live receipts, a named expiring credit is rejected exactly when expired or already claimed. Rejection changes neither receipts nor intent. Success records that credit and preserves an arm for a different named credit; otherwise it marks the attempt unconfirmed. A credit without both an ID and expiry cannot leave a per-credit receipt.

### Ownership and order

- **[Submission and recovery](../codex-rs/tui/src/app/dispatch_law.rs).** Only queued work is eligible. Thread work must precede its barrier; navigation may share its position. The lane distinguishes unsent work, a worker to abort and work already sent. Unacknowledged mutations fence the lane and recover waiting drafts; replies fence without treating them as drafts. A current navigation ticket must match ID, generation and live connection epoch. Given stable draft identities and append relationships, recovery skips an already represented cancellation snapshot; otherwise it inserts the draft before its first dependent append, preserving every other draft in order.
- **[Durable input](../codex-rs/core/src/session/queued_input/custody.rs).** The state carries the cleanup closure itself. Acceptance requires recording and both IDs to match. A checkpoint can take the closure only from accepted input; a veto can take it only before recording. Returning the closure closes custody. This does not establish that the checkpoint actually reached disk.
- **[Rewind](../codex-rs/state/src/runtime/thread_rewind/transition.rs).** A head change needs the expected generation, room to advance and a root exactly when initializing the catalog. Checkout arms a watch, not a branch insertion. Prompt observation can publish a pending edit only for a matching leaf and generation. The database supplies the active path, pending payload and leaf comparison, and commits the change.
- **[Idle drain](../codex-rs/app-server/src/turn_admission/gate.rs).** Idle close succeeds exactly when request permits, turn permits and observed running turns are all zero. Admission never reopens the gate. Acquisition and release change only the designated count; release requires a held permit. The surrounding mutex, non-cloneable permit and watch supply serialization and observation.

These are transition laws, not a proof that a task eventually runs, that every message arrives or that a crash preserves data. The real transport, storage and restart tests exercise those boundaries.

### Decisions and accounting

- **[Transcript controls](../codex-rs/tui/src/transcript_view/invocation/choices/fields.rs).** Visibility and format resolve independently by latest revision, with the right operand winning ties. A group toggle preserves formats. The viewer assigns revisions and routes gestures to the correct item and port.
- **[App tools](../codex-rs/connectors/src/app_tool_policy/decision.rs).** Disabled apps stay disabled. Tool and app defaults take precedence over risk hints; an absent hint is not evidence of safety. Approval precedence is managed, tool, link, app, then connector default or automatic. Configuration lookup and name matching precede this decision.
- **[Output allocation](../codex-rs/core/src/tools/code_mode/output_sections/allocation.rs) and [cuts](../codex-rs/utils/string/src/truncate/cut.rs).** Given indices sorted by demand, each section gets at most its cap. Grants plus remainder equal the budget. A remainder means all demands are satisfied. No unsatisfied section trails any grant by more than one byte. A middle cut spends its byte budget exactly before inward UTF-8 rounding, balancing the ends to within one byte. [Remapping](../codex-rs/utils/output-truncation/src/offset.rs) preserves boundary order: zero remains zero and a boundary inside the removed text moves to the end of the marker. The caller supplies the sorted permutation, charges the marker only for a hard cap, rounds the cut and supplies representable rendered offsets.
- **[Token attribution](../codex-rs/core/src/session/step_admission/allocation.rs).** Charges minus released context equal the signed measurement. Unknown shares split the residual; otherwise proportional floors leave rounding to the first contributor, or to the step when there are none. Missing slots or unrepresentable totals do not produce a bill. The proof does not validate a provider's token counts.
- **[Critical path](../codex-rs/utils/critical-path/src/partition.rs).** Each clipped segment partitions the remaining window into prefix, work and gap. For well-formed child intervals sorted by end, review overhead counts exactly the nanoseconds covered by none of them, including overlaps and retries. The observer supplies the timestamps, ordering and evidence of completeness.

These are deductive proofs over arbitrary inputs satisfying the contracts, not enumerations of example lists or bounded traces. They cover the selection algebra, not every dispatch path; decoded offsets, not the zstd decoder or crash recovery; the claim transition, not the clock, locking, durable commit or provider. The hash-map contract explicitly requires Verus's key model for `String` (deterministic hashing, compatible equality and faithful cloning).

## Running locally

Use the official [Verus release for Rust 1.99.1](https://github.com/verus-lang/verus/releases/tag/release%2F0.2026.11.02.8bf68ee) with its bundled Z3. From a disposable directory on Linux x86-64:

```sh
set -eu
version=0.2026.11.02.8bf68ee
gh release download "release/$version" -R verus-lang/verus -p "verus-$version-x86-linux.zip" -O verus.zip
echo 'f3a0119292df8855e4435da8130bee1873b0e6a60c306accf81a08ea687bba3c  verus.zip' | sha256sum -c -
unzip -q verus.zip
mkdir -p "$HOME/.local/opt"
mv -T verus-x86-linux "$HOME/.local/opt/verus-$version"
export PATH="$HOME/.local/opt/verus-$version:$PATH"
verus --version
```

Return to the checkout and run `just verify`. The [runner](../scripts/verify.py) checks the verifier and Rust versions, requires a successful whole-driver run with `--no-cheating` and rejects missing entry points. When changing Rust versions, qualify the corresponding Verus build and update the pin and archive digest together.

## Adding a guarantee

Import a production module by path. Keep its executable bodies and types identical in both builds; `verus_keep_ghost` admits contracts, lemmas and proof hints, not a second algorithm. Cargo alone needs serialization and other integration derives. Register the entry point in `REQUIRED`. Review preconditions at each unverified boundary and check that a plausible wrong edit fails verification.

The trust boundary includes Verus, its standard-library models, Z3, rustc and the module wiring. A green run does not prove that an unrelated caller uses the module, that allocation succeeds or that optimized machine code implements the source.
