use std::sync::Arc;

use anyhow::Result;
use anyhow::anyhow;
use codex_protocol::pins::PinBoard;
use codex_protocol::pins::ThreadPinsUpdatedEvent;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_rollout::state_db::StateDbHandle;
use codex_thread_store::PersistContext;
use tokio::sync::Mutex;

use super::Session;

enum PinStorage {
    Durable(StateDbHandle),
    Ephemeral(Arc<EphemeralPins>),
}

#[derive(Default)]
struct EphemeralPins(Mutex<PinBoard>);

pub(super) fn init_ephemeral(store: &codex_extension_api::ExtensionData) {
    store.insert(EphemeralPins::default());
}

impl Session {
    fn pin_storage(&self) -> Result<PinStorage> {
        if let Some(pins) = self.services.session_extension_data.get::<EphemeralPins>() {
            return Ok(PinStorage::Ephemeral(pins));
        }
        self.state_db()
            .map(PinStorage::Durable)
            .ok_or_else(|| anyhow!("Pins require local thread state"))
    }

    pub(crate) async fn read_pins(&self) -> Result<PinBoard> {
        match self.pin_storage()? {
            PinStorage::Durable(db) => db.read_pins(self.thread_id).await,
            PinStorage::Ephemeral(pins) => Ok(pins.0.lock().await.clone()),
        }
    }

    pub(crate) async fn set_pin(
        &self,
        turn_id: &str,
        key: &str,
        text: &str,
    ) -> Result<(i64, bool)> {
        let (board, changed) = match self.pin_storage()? {
            PinStorage::Durable(db) => {
                if db.get_thread(self.thread_id).await?.is_none() {
                    // A lazy thread only needs a metadata row before a real mutation.
                    if !PinBoard::default()
                        .set(key, text)
                        .map_err(|error| anyhow!(error))?
                    {
                        return Ok((0, false));
                    }
                    self.try_ensure_rollout_materialized(PersistContext::Standard)
                        .await?;
                }
                db.set_pin(self.thread_id, key, text).await?
            }
            PinStorage::Ephemeral(pins) => {
                let mut board = pins.0.lock().await;
                let changed = board.set(key, text).map_err(|error| anyhow!(error))?;
                (board.clone(), changed)
            }
        };
        let revision = board.revision;
        if changed {
            // This is a live client notification, not history or a trace event.
            self.deliver_event_raw(Event {
                id: turn_id.to_string(),
                msg: EventMsg::ThreadPinsUpdated(ThreadPinsUpdatedEvent {
                    thread_id: self.thread_id,
                    board,
                }),
            })
            .await;
        }
        Ok((revision, changed))
    }
}
