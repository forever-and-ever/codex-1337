//! Verus crate root. Each path is a shipping module; the driver supplies no executable definitions.
#![feature(proc_macro_hygiene)]

#[path = "../codex-rs/protocol/src/tool_name/identity.rs"]
pub mod identity;
pub use identity::ToolName;

#[path = "../codex-rs/ext/extension-api/src/tool_policy/selection.rs"]
pub mod selection;

#[path = "../codex-rs/rollout/src/framed/index.rs"]
mod index;

#[path = "../codex-rs/app-server/src/request_processors/account_processor/weekly_reset/automatic.rs"]
mod automatic;
