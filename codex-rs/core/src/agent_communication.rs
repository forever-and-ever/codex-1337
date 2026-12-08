//! Direct-message diagnostics and delivery ownership across queues and eviction.
//! Only history commitment consumes mail; dropping its last owner releases its attachments.

use codex_extension_api::ExtensionData;
use codex_extension_api::MessageLifecycleContributor;
use codex_extension_api::MessageLifecycleInput;
use codex_protocol::ThreadId;
use codex_protocol::protocol::InterAgentCommunication;
use codex_tool_call_id::ToolCallId;
use serde::Deserialize;
use serde::Serialize;
use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

pub(crate) static PENDING_MAILBOX_MESSAGES: codex_diagnostics::Gauge =
    codex_diagnostics::Gauge::new("core.mailbox.pending");

const AGENT_COMMUNICATION_TARGET: &str = "codex_otel.agent_communication";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentCommunicationKind {
    Spawn,
    Message,
    Followup,
    Result,
    CompletionWatcher,
}

impl AgentCommunicationKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Message => "message",
            Self::Followup => "followup",
            Self::Result | Self::CompletionWatcher => "result",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentCommunicationContext {
    pub(crate) kind: AgentCommunicationKind,
    pub(crate) sender_thread_id: ThreadId,
    pub(crate) origin: Option<String>,
    pub(crate) source_tool_call_id: Option<ToolCallId>,
}

impl AgentCommunicationContext {
    pub(crate) fn new(kind: AgentCommunicationKind, sender_thread_id: ThreadId) -> Self {
        Self {
            kind,
            sender_thread_id,
            origin: None,
            source_tool_call_id: None,
        }
    }

    pub(crate) fn with_origin(mut self, origin: Option<String>) -> Self {
        self.origin = origin;
        self
    }

    pub(crate) fn with_source_tool_call_id(mut self, id: Option<ToolCallId>) -> Self {
        self.source_tool_call_id = id;
        self
    }

    pub(crate) fn durable_origin(&self, fallback: &str) -> String {
        serde_json::json!([self.kind, self.origin.as_deref().unwrap_or(fallback)]).to_string()
    }
}

pub(crate) fn send_log_content(
    communication: &InterAgentCommunication,
) -> Option<Cow<'static, str>> {
    tracing::enabled!(target: AGENT_COMMUNICATION_TARGET, tracing::Level::INFO).then(|| {
        match &communication.encrypted_content {
            Some(content) => Cow::Owned(content.clone()),
            None => Cow::Borrowed("[plaintext]"),
        }
    })
}

pub(crate) fn emit_agent_communication_send(
    communication_id: &str,
    context: &AgentCommunicationContext,
    log_content: Option<&str>,
    receiver_thread_id: ThreadId,
) {
    let Some(content) = log_content else {
        return;
    };
    tracing::info!(
        target: AGENT_COMMUNICATION_TARGET,
        {
            event.name = "codex.agent_communication",
            communication_id,
            kind = context.kind.as_str(),
            state = "send",
            sender_thread_id = %context.sender_thread_id,
            receiver_thread_id = %receiver_thread_id,
            content,
        },
        "agent communication"
    );
}

pub(crate) fn emit_agent_communication_receive(communication_id: &str) {
    tracing::info!(
        target: AGENT_COMMUNICATION_TARGET,
        {
            event.name = "codex.agent_communication",
            communication_id,
            state = "receive",
        },
        "agent communication"
    );
}

/// Pending mail with shared ownership of its captured publication state.
/// Serialization preserves the protocol shape; restored historical mail is not republished.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PendingAgentMessage {
    communication: InterAgentCommunication,
    #[serde(skip)]
    pub(crate) delivery: Option<MessageDelivery>,
}

impl From<InterAgentCommunication> for PendingAgentMessage {
    fn from(communication: InterAgentCommunication) -> Self {
        Self::new(communication, /*delivery*/ None)
    }
}

impl Deref for PendingAgentMessage {
    type Target = InterAgentCommunication;
    fn deref(&self) -> &Self::Target {
        &self.communication
    }
}

impl PartialEq for PendingAgentMessage {
    fn eq(&self, other: &Self) -> bool {
        self.communication == other.communication
    }
}

impl PendingAgentMessage {
    pub(crate) fn new(
        communication: InterAgentCommunication,
        delivery: Option<MessageDelivery>,
    ) -> Self {
        Self {
            communication,
            delivery,
        }
    }
}

/// The publication state retained until this delivery is consumed or abandoned.
struct MessagePublication {
    input: MessageLifecycleInput,
    observers: Box<[Arc<dyn MessageLifecycleContributor>]>,
}

/// Clones follow one logical delivery through queues and share its consumption state.
#[derive(Clone)]
pub(crate) struct MessageDelivery {
    pub(crate) source_tool_call_id: Option<ToolCallId>,
    publication: Option<Arc<Mutex<Option<MessagePublication>>>>,
}

impl MessageDelivery {
    pub(crate) fn publish(
        context: &AgentCommunicationContext,
        observers: &[Arc<dyn MessageLifecycleContributor>],
    ) -> Option<Self> {
        Self::publish_durable(
            context.sender_thread_id,
            codex_protocol::ResponseItemId::with_suffix("msg", uuid::Uuid::now_v7()),
            context.source_tool_call_id.clone(),
            observers,
        )
    }

    pub(crate) fn publish_durable(
        sender: ThreadId,
        id: codex_protocol::ResponseItemId,
        source_tool_call_id: Option<ToolCallId>,
        observers: &[Arc<dyn MessageLifecycleContributor>],
    ) -> Option<Self> {
        if observers.is_empty() {
            return source_tool_call_id.map(|id| Self {
                source_tool_call_id: Some(id),
                publication: None,
            });
        }
        let input = MessageLifecycleInput {
            sender,
            data: ExtensionData::new(id.to_string()),
        };
        for observer in observers {
            observer.on_publish(&input);
        }
        let publication = MessagePublication {
            input,
            observers: observers.into(),
        };
        Some(Self {
            source_tool_call_id,
            publication: Some(Arc::new(Mutex::new(Some(publication)))),
        })
    }

    /// Commit this delivery and release its publication state, even if clones remain.
    pub(crate) fn consumed(&self, recipient: ThreadId) {
        let Some(publication) = self.take_publication() else {
            return;
        };
        for observer in &publication.observers {
            observer.on_consumed(&publication.input, recipient);
        }
    }

    /// Release abandoned capture even if disposable queue projections still exist.
    pub(crate) fn discard(&self) {
        drop(self.take_publication());
    }

    fn take_publication(&self) -> Option<MessagePublication> {
        self.publication
            .as_ref()?
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl fmt::Debug for MessageDelivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageDelivery").finish_non_exhaustive()
    }
}
