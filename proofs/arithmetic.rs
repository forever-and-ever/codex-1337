//! Dependency-free kernels checked with Rust's ordinary macro expansion as well.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene), verus::untrusted)]
#![allow(dead_code, reason = "The proof driver has no executable callers.")]

#[path = "../codex-rs/utils/string/src/truncate/cut.rs"]
mod cut;

#[path = "../codex-rs/core/src/tools/code_mode/output_sections/allocation.rs"]
mod allocation;

#[path = "../codex-rs/core/src/session/step_admission/allocation.rs"]
mod attribution;

#[path = "../codex-rs/utils/critical-path/src/partition.rs"]
mod partition;

#[path = "../codex-rs/utils/output-truncation/src/offset.rs"]
mod offset;

#[path = "../codex-rs/protocol/src/openrouter_window.rs"]
mod router_window;
