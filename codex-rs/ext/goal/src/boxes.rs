//! A quotabox pauses the goal and asks its agent to stop gracefully.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;

use codex_protocol::ThreadId;
use codex_protocol::goal_boxes::GoalBoxes;
use codex_protocol::goal_boxes::QuotaGauge;
use codex_protocol::goal_boxes::QuotaReading;
use codex_protocol::goal_boxes::Quotabox;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::ThreadGoal;
use codex_utils_template::Template;

use crate::steering::escape_xml_text;
use crate::steering::goal_context_input_item;
use crate::steering::parse_embedded_template;

/// A future a [`GoalBoxHost`] returns.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why the quota a quotabox watches cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaError {
    /// The thread's provider reports no quota a box can watch.
    Unsupported(String),
    /// The quota exists but cannot be read now.
    Unreadable(String),
}

impl fmt::Display for QuotaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) | Self::Unreadable(message) => f.write_str(message),
        }
    }
}

/// What the server lends goal boxes.
pub trait GoalBoxHost: Send + Sync {
    /// The quota of the provider account a root thread's requests draw on.
    fn quota(&self, thread_id: ThreadId) -> BoxFuture<'_, Result<QuotaReading, QuotaError>>;
    /// Tells a thread's clients something about its goal boxes, such as a halt.
    fn announce(&self, thread_id: ThreadId, message: String) -> BoxFuture<'_, ()>;
}

/// The host, installed once the server's request processors exist.
#[derive(Clone, Default)]
pub(crate) struct GoalBoxHostSlot(Arc<OnceLock<Arc<dyn GoalBoxHost>>>);

impl GoalBoxHostSlot {
    pub(crate) fn install(&self, host: Arc<dyn GoalBoxHost>) {
        if self.0.set(host).is_err() {
            tracing::warn!("goal box host installed twice; keeping the first");
        }
    }

    pub(crate) fn host(&self) -> Option<Arc<dyn GoalBoxHost>> {
        self.0.get().cloned()
    }
}

impl fmt::Debug for GoalBoxHostSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("GoalBoxHostSlot")
            .field(&self.0.get().is_some())
            .finish()
    }
}

/// A goal's quota limit and current reading.
#[derive(Debug, Clone, PartialEq)]
pub struct GoalBoxesReport {
    pub boxes: GoalBoxes,
    /// The quota as just read; `None` when nothing read it.
    pub gauge: Option<QuotaGauge>,
}

pub(crate) fn gauge(reading: Result<QuotaReading, QuotaError>) -> QuotaGauge {
    match reading {
        Ok(reading) => QuotaGauge::Read { reading },
        Err(error) => QuotaGauge::Unavailable {
            message: error.to_string(),
        },
    }
}

/// A quota reading at or below the user's floor, in the same unit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Halt {
    quotabox: Quotabox,
    reading: QuotaReading,
}

impl Halt {
    pub(crate) fn due(quotabox: Quotabox, reading: QuotaReading) -> Option<Self> {
        quotabox
            .reached_by(reading)?
            .then_some(Self { quotabox, reading })
    }

    pub(crate) fn announcement(self) -> String {
        let Self { quotabox, reading } = self;
        format!("Goal paused: quota fell to {reading}, reaching its quotabox of {quotabox}.")
    }

    pub(crate) fn refusal(self) -> String {
        let Self { quotabox, reading } = self;
        format!(
            "Quota is at {reading}, within the goal's quotabox of {quotabox}; lower or clear it first."
        )
    }
}

static HALT_TEMPLATE: LazyLock<Template> = LazyLock::new(|| {
    parse_embedded_template(include_str!("../templates/goals/halt.md"), "goals/halt.md")
});

/// Asks the agent to stop work because `halt` paused its goal.
pub(crate) fn halt_item(goal: &ThreadGoal, halt: Halt) -> Option<ResponseItem> {
    let objective = escape_xml_text(&goal.objective);
    let Halt { quotabox, reading } = halt;
    let cause =
        format!("quota fell to {reading}, reaching the quotabox the user set at {quotabox}");
    HALT_TEMPLATE
        .render([("cause", cause.as_str()), ("objective", objective.as_str())])
        .inspect_err(|err| tracing::error!("embedded goals/halt.md failed to render: {err}"))
        .ok()
        .map(goal_context_input_item)
}
