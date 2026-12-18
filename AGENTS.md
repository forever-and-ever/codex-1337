codex-1337: downstream fork of openai/codex; Linux and fullscreen TUI only

## gate
- `just test`, never `cargo test`; iterate narrowly, validate crate and workspace
- Before landing TUI changes: `just test -p codex-tui --lib` must pass
- Fork Rust: `scripts/check_fork_lints.py` must pass; never weaken `codex-rs/fork-lints.toml`
- `--all-features` only if needed
- Install: `scripts/install-local` (`local` profile); default dev/test for focused checks; no ad hoc profiles
- No broad reruns for timing failures under load
- Consequential agent-logic changes: extend existing integration cases before adding tests
- Update `README.md` on major feature changes and upstream merges; list only major user-facing differences from the merged release

## invariants
- Use synthetic examples; keep private hostnames, account names, paths and settings out of tracked files and commit messages
- Under formalization: `semantics.md` alone defines correctness within its scope; presume conflicting code or proofs wrong
- Merge upstream release tags, never upstream `main`; baseline: `git tag --merged HEAD 'rust-v[0-9]*' | sort -V | tail -1`; `origin/main` ≠ baseline
- Fork features in fork files; upstream seams only: module, call, match arm, fork state field
- Fork methods on upstream types in fork submodules; add fork traits, never extend upstream traits
- Dropped capability: set `Stage::Removed`, delete all dedicated code and files; widespread upstream edits → one inert stub
- Delete dead fork code
- Conflicts: apply fork intent to new upstream code; no upstream deletions until tree compiles
- Keep macOS and Windows code for merges; never validate or repair; delete only for another reason
- Exclusive states: one enum; no flag or `Option` restates a fact another value owns
- Realtime voice: keep compiling, no new fork work
- No inline-renderer parity; keep upstream legacy code where it eases merges; legacy-only presentation tests not release gates
- Shared rendering contracts, headless `codex exec`, server behavior, model-visible output stay supported and correct
- Transcript: events → owned reducer → immutable cells; never mutate emitted cells by index; replace only via `App::commit_transcript_splice`
- Thin TUI: attach, detach, reconnect and reload never change agent capabilities or work admission
- Thread coordination and durable delivery belong to app server; new task never waits for frontend; missing frontend never implies approval
- Never set `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `RUSTC_BOOTSTRAP`, or per-call linker/profile overrides; fix root Cargo config instead
- `/tmp` and Cargo targets never hold live IPC, locks, drafts, or sole copies of attachments; use `codex-uds` runtime dirs, Codex home, XDG
- Delete only test paths your run created; same owner, empty dir or empty `lsof` ≠ ownership
- Composer or paste state changes: update module docs in `chat_composer.rs` and `paste_burst.rs`
- `feature:` prompts: executor works in new `.worktrees/` worktree; primary fixes data model, placement, names, then reviews design fit

## routes
- Merging upstream, resolving merge conflicts, changing model-visible text or tool declarations → `docs/teleology.md`
- Naming native, owned, receipt, family, farm, retire, unload, close, reload, nested tool, roster → `docs/fork.md` Glossary
- Changing Cargo inputs, V8 artifacts, or profiles → `docs/fork.md` Build inputs
- Snapshot changes → `docs/fork.md` Snapshots
- Installing or numbering TUI builds → `docs/fork.md` Local TUI releases
- Deciding which providers may receive conversation data → `docs/fork.md` Provider data

## grants
- Staging only on explicit user request: never deploy (`scripts/install-local --staging`), enable or start it autonomously
- Publish validated features to `gha/main` unless held; install them and merged minor fixes on local production via `scripts/install-local`, idle rollover only
- Kaizen stops at upstream-owned files: edit only seams and what fork change breaks or falsifies; other defects → jira-at-home note
