//! Thread, typed RPC ID and prompt kind are common to the live UI and replay.
//! An item label selects a transcript cell, never a pending reply.
use super::reply_book::Prompt;
use crate::app_command::AppCommand;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ServerRequest;
use codex_protocol::ThreadId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedAppServerRequest {
    pub(crate) thread_id: String,
    pub(crate) request_id: RequestId,
    pub(crate) prompt: Prompt<(), String>,
}

impl ResolvedAppServerRequest {
    pub(crate) fn targets(
        &self,
        thread: ThreadId,
        id: &RequestId,
        prompt: Prompt<(), &str>,
    ) -> bool {
        self.request_id == *id
            && self.thread_id == thread.to_string()
            && self.prompt.matches(&prompt)
    }

    pub(crate) fn mcp(thread: ThreadId, id: RequestId, server: String) -> Self {
        Self {
            thread_id: thread.to_string(),
            request_id: id,
            prompt: Prompt::Mcp(server),
        }
    }
}

pub(in crate::app) fn prompt_for(request: &ServerRequest) -> Option<(&str, Prompt<(), &str>)> {
    Some(match request {
        ServerRequest::CommandExecutionRequestApproval { params, .. } => {
            (&params.thread_id, Prompt::Command)
        }
        ServerRequest::FileChangeRequestApproval { params, .. } => {
            (&params.thread_id, Prompt::Patch)
        }
        ServerRequest::PermissionsRequestApproval { params, .. } => {
            (&params.thread_id, Prompt::Permissions)
        }
        ServerRequest::ToolRequestUserInput { params, .. } => {
            (&params.thread_id, Prompt::Question(()))
        }
        ServerRequest::McpServerElicitationRequest { params, .. } => {
            (&params.thread_id, Prompt::Mcp(&params.server_name))
        }
        _ => return None,
    })
}

pub(in crate::app) fn answer_for(op: &AppCommand) -> Option<(&RequestId, Prompt<(), &str>)> {
    Some(match op {
        AppCommand::ExecApproval { id, .. } => (id, Prompt::Command),
        AppCommand::PatchApproval { id, .. } => (id, Prompt::Patch),
        AppCommand::RequestPermissionsResponse { id, .. } => (id, Prompt::Permissions),
        AppCommand::UserInputAnswer { id, .. } => (id, Prompt::Question(())),
        AppCommand::ResolveElicitation {
            request_id,
            server_name,
            ..
        }
        | AppCommand::ResolveUserVerification {
            request_id,
            server_name,
            ..
        } => (request_id, Prompt::Mcp(server_name)),
        _ => return None,
    })
}
