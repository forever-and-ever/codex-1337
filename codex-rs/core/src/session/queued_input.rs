//! A queued submission is not consumed by task registration. Its exact input
//! must cross the canonical rollout barrier before queue cleanup can proceed.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Mutex;

use codex_history::CodexHarnessMetadata;
use codex_history::QueuedInputReceipt;
use codex_history::ResponseItemEnvelope;
use codex_history::RolloutItem;
use codex_protocol::error::CodexErr;
use codex_protocol::openai_models::ModelInfo;
use tokio::sync::OnceCell;

use super::Session;
use super::TurnContext;
use super::TurnInput;
use super::UserInputMetadata;

type QueueCleanup = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

mod custody;
use custody::Custody;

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
                Custody::Awaiting(_) | Custody::Recording(_)
            )
        })
}

pub(crate) fn cancel_unrecorded_queued_input(turn: &TurnContext) {
    if let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() {
        drop(admission.pending().take());
    }
}

pub(crate) fn queued_input_id(input: &TurnInput) -> Option<&str> {
    match input {
        TurnInput::UserInput { metadata, .. } => metadata.queued_input_id.as_deref(),
        TurnInput::FunctionCallOutput(envelope) => envelope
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
struct QueuedInputReceipts(OnceCell<Mutex<HashMap<String, String>>>);

impl Session {
    pub(crate) async fn queued_input_turn_id(&self, id: &str) -> Result<Option<String>, CodexErr> {
        self.conversation.check_history_recovery()?;
        let live = self
            .live_thread_for_persistence("accept queued input")
            .map_err(io::Error::other)?;
        let runtime = self
            .services
            .thread_extension_data
            .get_or_init::<QueuedInputReceipts>(QueuedInputReceipts::default);
        let receipts = runtime
            .0
            .get_or_try_init(|| async {
                let receipts = live
                    .queued_input_receipts()
                    .await
                    .map_err(io::Error::other)?;
                Ok::<_, io::Error>(Mutex::new(
                    receipts
                        .into_iter()
                        .map(|receipt| (receipt.id, receipt.turn_id))
                        .collect(),
                ))
            })
            .await?;
        Ok(receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned())
    }

    pub(super) fn known_queued_input_turn_id(&self, id: &str) -> Option<String> {
        let runtime = self
            .services
            .thread_extension_data
            .get::<QueuedInputReceipts>()?;
        let receipts = runtime.0.get()?;
        receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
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
        match *admission.pending() {
            Custody::Accepted(..) => return true,
            Custody::Recording(_) => {}
            _ => return false,
        }
        // Projection can still be acknowledging an already synced append. Inspect
        // the writer-locked canonical generation, not the publication of its index.
        let Some(live) = self.live_thread() else {
            return false;
        };
        match live.queued_input_receipts().await {
            Ok(receipts) => receipts
                .iter()
                .any(|receipt| receipt.id == admission.id && receipt.turn_id == turn.sub_id),
            Err(error) => {
                tracing::warn!(turn_id = %turn.sub_id, %error, "could not verify queued input for recovery");
                false
            }
        }
    }

    /// Only release the queue row after the regular recovery checkpoint is published.
    pub(crate) async fn settle_accepted_queue_input(&self, turn: &TurnContext) {
        let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() else {
            return;
        };
        let released = admission.pending().release();
        if let Some((cleanup, receipt)) = released {
            if let Err(error) = self.publish_queue_receipt(receipt) {
                self.conversation.mark_history_recovery_required();
                tracing::error!(%error, "could not publish durable queue receipt");
                return;
            }
            cleanup().await;
        }
    }

    pub(super) async fn reject_queued_input(&self, turn: &TurnContext, id: &str) -> io::Result<()> {
        let Some(admission) = turn
            .extension_data
            .get::<QueuedInputAdmission>()
            .filter(|admission| admission.id == id)
        else {
            return Err(io::Error::other(
                "missing queue admission for rejected input",
            ));
        };
        let receipt = QueuedInputReceipt {
            id: id.to_owned(),
            turn_id: turn.sub_id.clone(),
        };
        let write = UncertainQueueWrite::new(self);
        let live = self
            .live_thread_for_persistence("record queued input veto")
            .map_err(io::Error::other)?;
        live.append_items(&[RolloutItem::QueuedInputRejected(receipt.clone())])
            .await
            .map_err(io::Error::other)?;
        write.flush().await?.publish_queue_receipt(receipt)?;
        let cleanup = admission.pending().veto();
        if let Some(cleanup) = cleanup {
            cleanup().await;
        }
        Ok(())
    }

    fn publish_queue_receipt(&self, receipt: QueuedInputReceipt) -> io::Result<()> {
        let missing = || io::Error::other("queue receipt index was not initialized");
        let runtime = self
            .services
            .thread_extension_data
            .get::<QueuedInputReceipts>()
            .ok_or_else(missing)?;
        runtime
            .0
            .get()
            .ok_or_else(missing)?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(receipt.id, receipt.turn_id);
        Ok(())
    }
}

/// Keep receipts, turn and cancellation guard together until the writer flushes.
pub(super) struct QueuedBatch<'a> {
    write: UncertainQueueWrite<'a>,
    turn: &'a TurnContext,
    receipts: Vec<QueuedInputReceipt>,
}

impl<'a> QueuedBatch<'a> {
    pub(super) fn begin(
        session: &'a Session,
        turn: &'a TurnContext,
        items: &[ResponseItemEnvelope],
    ) -> Option<Self> {
        let receipts: Vec<_> = items
            .iter()
            .filter_map(|item| item.metadata.as_ref()?.queued_input.clone())
            .collect();
        if receipts.is_empty() {
            return None;
        }
        if let Some(admission) = turn.extension_data.get::<QueuedInputAdmission>() {
            admission.pending().begin();
        }
        Some(Self {
            write: UncertainQueueWrite::new(session),
            turn,
            receipts,
        })
    }

    pub(super) async fn commit(self, persisted: bool) -> io::Result<()> {
        if !persisted {
            return Err(io::Error::other("failed to record queued input"));
        }
        let session = self.write.flush().await?;
        let admission = self.turn.extension_data.get::<QueuedInputAdmission>();
        for receipt in self.receipts {
            let unclaimed = match &admission {
                Some(owner) => owner
                    .pending()
                    .accept(&owner.id, &self.turn.sub_id, receipt),
                None => Some(receipt),
            };
            if let Some(receipt) = unclaimed {
                session.publish_queue_receipt(receipt)?;
            }
        }
        Ok(())
    }
}

/// Cancellation or a write error can leave an append in the writer's custody.
/// Only reopening canonical history may decide whether it landed.
struct UncertainQueueWrite<'a> {
    session: &'a Session,
    flushed: bool,
}

impl<'a> UncertainQueueWrite<'a> {
    fn new(session: &'a Session) -> Self {
        Self {
            session,
            flushed: false,
        }
    }

    async fn flush(mut self) -> io::Result<&'a Session> {
        self.session.flush_rollout().await?;
        self.flushed = true;
        Ok(self.session)
    }
}

impl Drop for UncertainQueueWrite<'_> {
    fn drop(&mut self) {
        if !self.flushed {
            self.session.conversation.mark_history_recovery_required();
        }
    }
}
