//! Verus crate root. Each path is a shipping module; the driver supplies no executable definitions.
#![feature(proc_macro_hygiene)]
#![verus::untrusted]

mod key_view;

#[path = "../codex-rs/host-access/src/law.rs"]
mod host_access;

#[path = "../codex-rs/protocol/src/tool_name/identity.rs"]
pub mod identity;
pub use identity::ToolName;
extern crate self as codex_protocol;
#[path = "../codex-rs/protocol/src/tool_policy.rs"]
pub mod tool_policy;

#[path = "../codex-rs/codex-mcp/src/elicitation_authority/route.rs"]
mod consent;

#[path = "../codex-rs/http-client/src/disclosure/law.rs"]
mod disclosure;

extern crate self as codex_history;
#[path = "../codex-rs/history/src/queued_input_receipt.rs"]
mod receipt;
pub use receipt::QueueDisposition;
pub use receipt::QueueReceipts;
pub use receipt::QueuedInputReceipt;

#[path = "../codex-rs/ext/extension-api/src/tool_policy/selection.rs"]
pub mod selection;

#[path = "../codex-rs/rollout/src/framed/index.rs"]
mod index;

#[path = "../codex-rs/app-server/src/request_processors/account_processor/weekly_reset/automatic.rs"]
mod automatic;

#[path = "../codex-rs/tui/src/transcript_view/invocation/choices/fields.rs"]
mod fields;

#[path = "../codex-rs/connectors/src/app_tool_policy/decision.rs"]
mod appauth;

#[path = "../codex-rs/app-server/src/turn_admission/gate.rs"]
mod gate;

#[path = "../codex-rs/core/src/session/queued_input/custody.rs"]
mod custody;

#[path = "../codex-rs/state/src/runtime/thread_rewind/transition.rs"]
mod head;

#[path = "../codex-rs/tui/src/app/dispatch_law.rs"]
mod dispatch;

#[path = "../codex-rs/core/src/tools/registry/authority.rs"]
mod authority;

#[path = "../codex-rs/tui/src/reload/handoff.rs"]
mod handoff;

#[path = "../codex-rs/core/src/tools/fence/barrier.rs"]
mod barrier;

#[path = "../codex-rs/thread-store/src/local/thread_history/projection.rs"]
mod projection;

#[path = "../codex-rs/tui/src/transcript_view/dialogue/visibility.rs"]
mod visibility;

#[path = "../codex-rs/app-server-protocol/src/protocol/v2/thread_branches/versions.rs"]
mod versions;

#[path = "../codex-rs/state/src/runtime/queued_items/order.rs"]
mod queue_order;

#[path = "../codex-rs/state/src/runtime/agent_mail/identity.rs"]
mod inbox;

#[path = "../codex-rs/core/src/session/agent_mail/recovery.rs"]
mod mail_order;

#[path = "../codex-rs/config/src/types/app_tool_binding.rs"]
mod app_binding;

#[path = "../codex-rs/protocol/src/permissions/access.rs"]
mod access;

#[path = "../codex-rs/protocol/src/request_permissions/scope.rs"]
pub mod request_permissions;

#[path = "../codex-rs/core/src/state/grants.rs"]
mod grants;

#[path = "../codex-rs/core/src/session/prompts/slots.rs"]
mod slots;

#[path = "../codex-rs/core/src/tools/orchestrator/retry.rs"]
mod retry;

#[path = "../codex-rs/tui/src/chatwidget/delivery.rs"]
mod delivery;

#[path = "../codex-rs/tui/src/chatwidget/session_draft/admission.rs"]
mod draft;

#[path = "../codex-rs/tui/src/app/queued_messages/removal.rs"]
mod removal;

#[path = "../codex-rs/app-server/src/reply_audience.rs"]
mod audience;

#[path = "../codex-rs/tui/src/bottom_pane/async_questions/cohort.rs"]
mod cohort;

#[path = "../codex-rs/tui/src/transcript_view/feed/calls.rs"]
mod calls;

#[path = "../codex-rs/tui/src/app/reply_book.rs"]
mod reply_book;
