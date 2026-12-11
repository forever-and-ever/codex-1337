mod contract;
mod description;
mod discovery;
pub mod grpc;
pub mod host;
pub mod presentation;
mod process_metrics;
mod response;
mod roster;
mod runtime;
mod session;
mod sh;
mod shared_catalog;

pub use description::CODE_MODE_PRAGMA_PREFIX;
pub use description::CodeModeToolKind;
pub use description::DeferredToolDiscovery;
pub use description::ExecDefinition;
pub use description::ExecDefinitions;
pub use description::ImageDetailVisibility;
pub use description::MediaHelpers;
pub use description::TOOL_SEARCH_GUIDANCE;
pub use description::ToolDefinition;
pub use description::ToolNamespaceDescription;
pub use description::augment_tool_definition;
pub use description::build_exec_tool_description;
pub use description::build_exec_tool_description_and_definitions;
pub use description::build_exec_tool_description_and_definitions_for;
pub use description::build_exec_tool_description_for;
pub use description::build_wait_tool_description;
pub use description::is_code_mode_nested_tool;
pub use description::normalize_code_mode_identifier;
pub use description::parse_exec_source;
pub use discovery::EnabledToolMetadata;
pub use discovery::enabled_tool_metadata;
pub use process_metrics::CodeModeProcessMetrics;
pub use process_metrics::CodeModeProcessMetricsSample;
pub use response::DEFAULT_IMAGE_DETAIL;
pub use response::FunctionCallOutputContentItem;
pub use response::ImageDetail;
pub use roster::ROSTER_TAGS;
pub use roster::RosterEntry;
pub use roster::RosterRecord;
pub use roster::UndeclaredTool;
pub use roster::render_roster;
pub use roster::render_roster_amendment;
pub use roster::roster;
pub use roster::roster_record;
pub use runtime::CodeModeNestedToolCall;
pub use runtime::DEFAULT_EXEC_YIELD_TIME_MS;
pub use runtime::DEFAULT_MAX_OUTPUT_TOKENS_PER_EXEC_CALL;
pub use runtime::ExecuteRequest;
pub use runtime::ExecuteToPendingOutcome;
pub use runtime::MissingCodeModeHostDuration;
pub use runtime::RuntimeResponse;
pub use runtime::TerminateRequest;
pub use runtime::WaitOutcome;
pub use runtime::WaitRequest;
pub use runtime::WaitToPendingOutcome;
pub use runtime::WaitToPendingRequest;
pub use session::CellId;
pub use session::CellOutcome;
pub use session::CodeModeOutputTruncation;
pub use session::CodeModeSession;
pub use session::CodeModeSessionCellExecutionLimits;
pub use session::CodeModeSessionDelegate;
pub use session::CodeModeSessionOptions;
pub use session::CodeModeSessionProvider;
pub use session::CodeModeSessionProviderFuture;
pub use session::CodeModeSessionResultFuture;
pub use session::CodeModeToolResult;
pub use session::NoopCodeModeSessionDelegate;
pub use session::NotificationFuture;
pub use session::StartedCell;
pub use session::ToolInvocationFuture;
pub use sh::is_exec_command;

/// Whether Code Mode restores source schemas before Responses-only constraints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SchemaComposition {
    #[default]
    Legacy,
    IntersectSiblings,
}

pub const PUBLIC_TOOL_NAME: &str = "exec";
pub const WAIT_TOOL_NAME: &str = "wait";
