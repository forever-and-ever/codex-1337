//! A queued submission is not consumed by task registration. Its exact input
//! must cross the canonical rollout barrier before queue cleanup can proceed.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;

use codex_history::CodexHarnessMetadata;
use codex_history::QueueDisposition;
use codex_history::QueueReceipts;
use codex_history::QueuedInputReceipt;
use codex_history::ResponseItemEnvelope;
use codex_history::RolloutItem;
use codex_protocol::error::CodexErr;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::protocol::EventMsg;
use futures::future::Either;
use tokio::sync::OnceCell;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::SemaphorePermit;
use tokio_util::task::task_tracker::TaskTrackerToken;

use super::Session;
use super::TurnContext;
use super::TurnInput;
use super::UserInputMetadata;
use custody::Custody;
use custody::Recovery;

mod custody;

type QueueCleanup = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

pub(crate) struct QueuedInputAdmission {
    pub(crate) id: String,
    pending: Mutex<Custody<QueueCleanup>>,
}

impl QueuedInputAdmission {
    pub(crate) fn new<F>(id: String, cleanup: impl FnOnce() -> F + Send + 'static) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        Self {
            id,
            pending: Mutex::new(Custody::Awaiting(Box::new(move || Box::pin(cleanup())))),
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Custody<QueueCleanup>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(super) fn queued_input_awaits_acceptance(turn: &TurnContext) -> bool {
    turn.extension_data
        .get::<QueuedInputAdmission>()
        .is_some_and(|admission| {
            matches!(
                *admission.pending(),
                Custody::Awaiting(_) | Custody::Writing(..)
            )
        })
}

pub(crate) fn cancel_unrecorded_queued_input(turn: &TurnContext) {
    if let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() {
        admission.pending().withdraw();
    }
}

pub(crate) fn queued_input_id(input: &TurnInput) -> Option<&str> {
    match input {
        TurnInput::UserInput { metadata, .. } => metadata.queued_input_id.as_deref(),
        TurnInput::FunctionCallOutput { item: envelope, .. } => envelope
            .metadata
            .as_ref()?
            .queued_input
            .as_ref()
            .map(|receipt| receipt.id.as_str()),
        _ => None,
    }
}

pub(super) fn prompt_envelope_metadata(
    input: &UserInputMetadata,
    turn_id: &str,
) -> Option<CodexHarnessMetadata> {
    (input.acceptance_order.is_some() || input.queued_input_id.is_some()).then(|| {
        CodexHarnessMetadata {
            user_input_order: input.acceptance_order,
            queued_input: input.queued_input_id.clone().map(|id| QueuedInputReceipt {
                id,
                turn_id: turn_id.to_owned(),
            }),
            ..Default::default()
        }
    })
}

#[derive(Default)]
struct ReceiptIndex(OnceCell<Mutex<QueueReceipts>>);

impl Session {
    pub(crate) async fn queued_input_turn_id(&self, id: &str) -> Result<Option<String>, CodexErr> {
        self.conversation.check_history_recovery()?;
        let live = self
            .live_thread_for_persistence("accept queued input")
            .map_err(io::Error::other)?;
        self.services
            .thread_extension_data
            .get_or_init::<ReceiptIndex>(ReceiptIndex::default)
            .0
            .get_or_try_init(|| async {
                live.queued_input_receipts()
                    .await
                    .map(Mutex::new)
                    .map_err(io::Error::other)
            })
            .await?;
        self.known_queued_input_turn_id(id)
    }

    // Recheck under terminal publication at admission. An earlier lookup may
    // predate a cancelled write, and a cold cache is not evidence of absence.
    pub(super) fn known_queued_input_turn_id(&self, id: &str) -> Result<Option<String>, CodexErr> {
        self.conversation.check_history_recovery()?;
        self.with_queue_receipts(|index| Ok(index.get(id).map(|(turn, _)| turn.clone())))
            .map_err(CodexErr::from)
    }

    fn with_queue_receipts<T>(
        &self,
        apply: impl FnOnce(&mut QueueReceipts) -> io::Result<T>,
    ) -> io::Result<T> {
        let missing = || io::Error::other("queue receipt index was not initialized");
        let runtime = self
            .services
            .thread_extension_data
            .get::<ReceiptIndex>()
            .ok_or_else(missing)?;
        let mut index = runtime
            .0
            .get()
            .ok_or_else(missing)?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apply(&mut index)
    }

    pub(crate) async fn record_queued_tool_output(
        &self,
        turn: &TurnContext,
        model: &ModelInfo,
        item: ResponseItemEnvelope,
    ) -> io::Result<()> {
        let (items, images) = self
            .prepare_conversation_items_for_history(turn, model, vec![item])
            .await;
        self.record_prepared_items(
            turn, model, items, images, /*realtime*/ None, /*origin*/ None,
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn recoverable_queued_turn(&self, turn: &TurnContext) -> bool {
        let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() else {
            return false;
        };
        match admission.pending().recovery() {
            Recovery::Continue => return true,
            Recovery::InspectHistory => {}
            Recovery::Skip => return false,
        }
        // Projection can still be acknowledging an already synced append. Inspect
        // the writer-locked canonical generation, not the publication of its index.
        let Some(live) = self.live_thread() else {
            return false;
        };
        match live.queued_input_receipts().await {
            Ok(receipts) => receipts.admitted(&admission.id, &turn.sub_id),
            Err(error) => {
                tracing::warn!(turn_id = %turn.sub_id, %error, "could not verify queued input for recovery");
                false
            }
        }
    }

    /// Publish input after its recovery checkpoint. A veto has no checkpoint.
    pub(crate) async fn settle_accepted_queue_input(&self, turn: &TurnContext) -> io::Result<()> {
        let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() else {
            return Ok(());
        };
        let released = self
            .with_queue_receipts(|index| {
                admission
                    .pending()
                    .release(index)
                    .map_err(|()| io::Error::other("conflicting queue disposition"))
            })
            .inspect_err(|_| {
                self.conversation.mark_history_recovery_required();
            })?;
        if let Some(cleanup) = released {
            cleanup().await;
        }
        Ok(())
    }

    pub(super) async fn reject_queued_input(&self, turn: &TurnContext, id: &str) -> io::Result<()> {
        let receipt = QueuedInputReceipt {
            id: id.to_owned(),
            turn_id: turn.sub_id.clone(),
        };
        let write = QueueWrite::begin(self, turn, receipt.clone(), QueueDisposition::Veto)?;
        self.live_thread_for_persistence("record queued input veto")
            .map_err(io::Error::other)?
            .append_items(&[RolloutItem::QueuedInputRejected(receipt)])
            .await
            .map_err(io::Error::other)?;
        write.flush().await?;
        self.settle_accepted_queue_input(turn).await
    }
}

/// Own the final envelopes while awaiting settings, append and (for a queue row) sync.
pub(super) struct PreparedAppend<'a> {
    session: &'a Session,
    items: Vec<ResponseItemEnvelope>,
    queue: Option<QueueWrite<'a>>,
}

impl<'a> PreparedAppend<'a> {
    pub(super) fn new(
        session: &'a Session,
        turn: &TurnContext,
        items: Vec<ResponseItemEnvelope>,
    ) -> io::Result<Self> {
        let mut receipts = items
            .iter()
            .filter_map(|item| item.metadata.as_ref()?.queued_input.as_ref());
        let queue = if let Some(receipt) = receipts.next() {
            let write = QueueWrite::begin(session, turn, receipt.clone(), QueueDisposition::Input)?;
            if receipts.next().is_some() {
                return Err(io::Error::other(
                    "multiple queue receipts for one admission",
                ));
            }
            Some(write)
        } else {
            None
        };
        Ok(Self {
            session,
            items,
            queue,
        })
    }

    pub(super) async fn persist(
        self,
        initial_settings: Option<EventMsg>,
        review: Option<TaskTrackerToken>,
        early_guard: Option<OwnedSemaphorePermit>,
        settings_guard: Option<SemaphorePermit<'_>>,
    ) -> io::Result<bool> {
        let items = initial_settings
            .into_iter()
            .map(RolloutItem::EventMsg)
            .chain(self.items.into_iter().map(RolloutItem::ResponseItem))
            .collect::<Vec<_>>();
        let persisted = if let Some(token) = review {
            match self.session.start_review_write(items, token, early_guard) {
                Either::Left(result) => result,
                Either::Right(recording) => recording.await.unwrap_or(false),
            }
        } else {
            let _guard = early_guard;
            self.session.persist_rollout_items(&items).await
        };
        drop(settings_guard);
        if let Some(write) = self.queue {
            if !persisted {
                return Err(io::Error::other("failed to record queued input"));
            }
            write.flush().await?;
        }
        Ok(persisted)
    }
}

/// Cancellation may leave the append with the writer. Only reopening canonical
/// history can decide whether the row can be admitted again.
struct QueueWrite<'a> {
    session: &'a Session,
    admission: Arc<QueuedInputAdmission>,
    confirmed: bool,
}

impl<'a> QueueWrite<'a> {
    fn begin(
        session: &'a Session,
        turn: &TurnContext,
        receipt: QueuedInputReceipt,
        purpose: QueueDisposition,
    ) -> io::Result<Self> {
        let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() else {
            session.conversation.mark_history_recovery_required();
            return Err(io::Error::other("missing queue admission"));
        };
        let write = Self {
            session,
            admission,
            confirmed: false,
        };
        if !write
            .admission
            .pending()
            .begin(&write.admission.id, &turn.sub_id, receipt, purpose)
        {
            return Err(io::Error::other(
                "unexpected queue receipt or duplicate disposition",
            ));
        }
        Ok(write)
    }

    async fn flush(mut self) -> io::Result<()> {
        self.session
            .live_thread_for_persistence("confirm queued input")
            .map_err(io::Error::other)?
            .flush()
            .await
            .map_err(io::Error::other)?;
        if !self.admission.pending().confirm() {
            return Err(io::Error::other("queue admission retired during flush"));
        }
        self.confirmed = true;
        Ok(())
    }
}

impl Drop for QueueWrite<'_> {
    fn drop(&mut self) {
        if !self.confirmed {
            self.session.conversation.mark_history_recovery_required();
        }
    }
}
