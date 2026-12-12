//! Only the managed daemon watches armed accounts. The durable claim precedes the POST:
//! a crash may lose an attempt, but cannot turn one authorization into two spends.
use super::AccountRequestProcessor;
use super::quota::QuotaCapability;
use super::quota_cache::QuotaFreshness;
use super::quota_cache::QuotaUsage;
use super::rate_limit_resets::ResetCreditAuthority;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::ConsumeAccountRateLimitResetCreditOutcome as Outcome;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::RateLimitResetCreditStatus;
use codex_app_server_protocol::RateLimitResetType;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::SetWeeklyResetParams;
use codex_app_server_protocol::WeeklyReset;
use codex_app_server_protocol::WeeklyResetState as State;
use codex_app_server_protocol::WeeklyResetUpdate;
use codex_login::AuthManager;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::sync::Notify;
use tokio::sync::Semaphore;
use tokio::sync::SemaphorePermit;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const STALE: &str = "Auto-redeem changed. Reopen the reset picker.";
const ARMED: &str = "Cancel weekly auto-redeem before using a reset manually.";

#[derive(Default, Serialize, Deserialize)]
struct Record {
    revision: u32,
    intent: Intent,
}

#[derive(Default, Serialize, Deserialize)]
enum Intent {
    #[default]
    Off,
    Armed {
        credit_id: Option<String>,
        expires_at: Option<i64>,
    },
    Attempt(Option<Outcome>),
}

impl Record {
    fn view(&self, account_id: String) -> WeeklyReset {
        let state = match self.intent {
            Intent::Off => State::Off,
            Intent::Armed { .. } => State::Armed,
            Intent::Attempt(None) => State::Unconfirmed,
            Intent::Attempt(Some(Outcome::Reset | Outcome::AlreadyRedeemed)) => State::Redeemed,
            Intent::Attempt(Some(Outcome::NoCredit)) => State::Unavailable,
            Intent::Attempt(Some(Outcome::NothingToReset)) => State::NothingToReset,
        };
        WeeklyReset {
            account_id,
            revision: self.revision,
            state,
        }
    }
}

type Records = HashMap<String, Record>;

pub(super) struct WeeklyResets {
    home: PathBuf,
    changed: Notify,
    dispatch: Semaphore,
}

impl WeeklyResets {
    pub(super) fn new(home: PathBuf) -> Self {
        Self {
            home,
            changed: Notify::new(),
            dispatch: Semaphore::new(1),
        }
    }

    // Manual operations are already serialized with each other by account-auth. Prevent a
    // fresh confirmation read during the POST from authorizing a second concurrent spend.
    fn admission(&self) -> Result<SemaphorePermit<'_>, JSONRPCErrorError> {
        self.dispatch
            .try_acquire()
            .map_err(|_| invalid_request("A weekly reset is in progress. Check /status shortly."))
    }

    fn read(&self) -> io::Result<Records> {
        match std::fs::read(self.home.join("weekly-resets.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Records::new()),
            Err(error) => Err(error),
        }
    }

    async fn snapshots(self: &Arc<Self>) -> io::Result<Records> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || store.read()).await?
    }

    // Revision also rejects an old poll that raced a cancel followed by a new arm.
    async fn replace(
        self: &Arc<Self>,
        previous: WeeklyReset,
        intent: Intent,
    ) -> Result<WeeklyReset, JSONRPCErrorError> {
        let store = Arc::clone(self);
        let commit = move || -> io::Result<Option<WeeklyReset>> {
            let lock = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(store.home.join("weekly-resets.lock"))?;
            lock.lock()?;
            let mut records = store.read()?;
            let record = records.entry(previous.account_id.clone()).or_default();
            if record.view(previous.account_id.clone()) != previous {
                return Ok(None);
            }
            record.revision = record
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other(STALE))?;
            record.intent = intent;
            let updated = record.view(previous.account_id);
            let file = NamedTempFile::new_in(&store.home)?;
            serde_json::to_writer(&file, &records)?;
            file.as_file().sync_all()?;
            file.persist(store.home.join("weekly-resets.json"))?;
            File::open(&store.home)?.sync_all()?;
            Ok(Some(updated))
        };
        tokio::task::spawn_blocking(commit)
            .await
            .map_err(|e| internal_error(e.to_string()))?
            .map_err(|e| internal_error(format!("Cannot save auto-redeem: {e}")))?
            .ok_or_else(|| invalid_request(STALE))
    }
}

impl AccountRequestProcessor {
    pub(super) async fn weekly_reset_for(&self, manager: &AuthManager) -> Option<WeeklyReset> {
        let id = manager.selected_account_id()?;
        match self.weekly_resets.as_ref()?.snapshots().await {
            Ok(mut records) => Some(records.remove(&id).unwrap_or_default().view(id)),
            Err(error) => {
                tracing::warn!(%error, "Cannot read auto-redeem");
                None
            }
        }
    }

    pub(super) async fn check_manual_reset(
        &self,
        authority: &ResetCreditAuthority,
    ) -> Result<(), JSONRPCErrorError> {
        if let Some(store) = &self.weekly_resets
            && authority.auth_manager.selected_account_id().is_some()
        {
            let previous = authority
                .weekly
                .as_ref()
                .ok_or_else(|| invalid_request(STALE))?;
            let _admission = store.admission()?;
            let mut records = store
                .snapshots()
                .await
                .map_err(|e| internal_error(e.to_string()))?;
            let current = records.remove(&previous.account_id).unwrap_or_default();
            if matches!(current.intent, Intent::Armed { .. }) {
                return Err(invalid_request(ARMED));
            }
            if current.revision != previous.revision {
                return Err(invalid_request(STALE));
            }
        }
        Ok(())
    }

    pub(crate) async fn set_weekly_reset(
        &self,
        params: SetWeeklyResetParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let store = self
            .weekly_resets
            .as_ref()
            .ok_or_else(|| invalid_request("Auto-redeem requires the managed daemon."))?;
        let (previous, intent) = match params {
            SetWeeklyResetParams::Arm {
                confirmation,
                credit_id,
                revision,
            } => {
                let (_, authority) = self.rate_limit_reset_backend_client(&confirmation).await?;
                let previous = authority
                    .weekly
                    .as_ref()
                    .filter(|state| state.revision == revision && state.state != State::Armed)
                    .ok_or_else(|| invalid_request(STALE))?;
                let credits = &authority.credits;
                let unavailable =
                    || invalid_request("Reset unavailable. Refresh and choose again.");
                if credits.available_count <= 0 {
                    return Err(unavailable());
                }
                let expires_at = match credit_id.as_deref() {
                    Some(id) => {
                        credits
                            .credits
                            .iter()
                            .flatten()
                            .find(|credit| {
                                !id.is_empty()
                                    && credit.id == id
                                    && credit.status == RateLimitResetCreditStatus::Available
                                    && credit.reset_type == RateLimitResetType::CodexRateLimits
                                    && credit
                                        .expires_at
                                        .is_none_or(|at| at > chrono::Utc::now().timestamp())
                            })
                            .ok_or_else(unavailable)?
                            .expires_at
                    }
                    None if credits.credits.as_ref().is_none_or(Vec::is_empty) => None,
                    None => return Err(unavailable()),
                };
                (
                    previous.clone(),
                    Intent::Armed {
                        credit_id,
                        expires_at,
                    },
                )
            }
            SetWeeklyResetParams::Cancel {
                account_id,
                revision,
            } => (
                WeeklyReset {
                    account_id,
                    revision,
                    state: State::Armed,
                },
                Intent::Off,
            ),
        };
        let updated = {
            let _admission = store.admission()?;
            store.replace(previous, intent).await?
        };
        store.changed.notify_one();
        self.publish_weekly_reset(updated.clone()).await;
        Ok(Some(WeeklyResetUpdate { reset: updated }.into()))
    }

    async fn publish_weekly_reset(&self, update: WeeklyReset) {
        self.outgoing
            .send_server_notification(ServerNotification::WeeklyResetUpdated(WeeklyResetUpdate {
                reset: update,
            }))
            .await;
    }

    pub(crate) fn start_weekly_resets(self: &Arc<Self>) -> Option<AbortOnDropHandle<()>> {
        let store = Arc::clone(self.weekly_resets.as_ref()?);
        let processor = Arc::clone(self);
        Some(AbortOnDropHandle::new(tokio::spawn(async move {
            loop {
                let mut watching = false;
                match store.snapshots().await {
                    Ok(records) => {
                        for (id, record) in records {
                            let previous = record.view(id);
                            if let Intent::Armed {
                                credit_id,
                                expires_at,
                            } = record.intent
                            {
                                watching = true;
                                if let Err(error) =
                                    Box::pin(processor.check_weekly_reset(
                                        &store, previous, credit_id, expires_at,
                                    ))
                                    .await
                                {
                                    tracing::warn!(message = %error.message, "Weekly reset check failed");
                                }
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Cannot load weekly resets");
                        watching = true;
                    }
                }
                tokio::select! {
                    () = store.changed.notified() => {},
                    () = tokio::time::sleep(Duration::from_mins(1)), if watching => {},
                }
            }
        })))
    }

    async fn check_weekly_reset(
        &self,
        store: &Arc<WeeklyResets>,
        previous: WeeklyReset,
        credit_id: Option<String>,
        expires_at: Option<i64>,
    ) -> Result<(), JSONRPCErrorError> {
        let id = &previous.account_id;
        if expires_at.is_some_and(|at| at <= chrono::Utc::now().timestamp()) {
            self.publish_weekly_reset(
                store
                    .replace(previous, Intent::Attempt(Some(Outcome::NoCredit)))
                    .await?,
            )
            .await;
            return Ok(());
        }
        let config = self.load_latest_config().await;
        let read = self
            .quota_reader_for_config(&config)
            .read_openai(
                id.clone(),
                QuotaCapability::Passive,
                QuotaFreshness::Refresh,
            )
            .await
            .map_err(|e| internal_error(e.to_string()))?;
        let Some(QuotaUsage::Openai(usage)) = read.usage else {
            return Ok(());
        };
        // A failed refresh can retain old windows. Only an unexpired weekly window in
        // the main Codex bucket counts, never a model-specific cap or a generic 429.
        if read.error.is_some()
            || !usage.rate_limits.iter().any(|snapshot| {
                snapshot.limit_id.as_deref() == Some("codex")
                    && snapshot
                        .primary
                        .iter()
                        .chain(&snapshot.secondary)
                        .any(|window| {
                            window.window_minutes == Some(10_080)
                                && window.used_percent >= 100.0
                                && window
                                    .resets_at
                                    .is_some_and(|at| at > chrono::Utc::now().timestamp())
                        })
            })
        {
            return Ok(());
        }
        let scoped = self
            .auth_manager
            .for_account(id)
            .await
            .map_err(|e| internal_error(e.to_string()))?;
        let credentials = Self::captured_backend_credentials(&scoped)?;
        let Some((auth, factory)) = credentials.auth_with_http_client_factory().await else {
            return Ok(());
        };
        if !auth.uses_codex_backend()
            || auth.get_account_id().is_none()
            || usage
                .account_id
                .as_ref()
                .is_some_and(|account| Some(account) != auth.get_account_id().as_ref())
            || usage
                .user_id
                .as_ref()
                .is_some_and(|user| Some(user) != auth.get_chatgpt_user_id().as_ref())
        {
            return Err(invalid_request("Weekly reset payer mismatch."));
        }
        let client = self
            .backend_client_for_config(&config, &credentials, &auth, factory)
            .await?;
        let (updated, result) = {
            let _permit = store
                .dispatch
                .acquire()
                .await
                .map_err(|error| internal_error(error.to_string()))?;
            let claimed = store.replace(previous, Intent::Attempt(None)).await?;
            let key = Uuid::new_v4().to_string();
            let result = Self::spend_reset(&client, &key, credit_id.as_deref()).await;
            let updated = match &result {
                Ok(outcome) => {
                    store
                        .replace(claimed, Intent::Attempt(Some(*outcome)))
                        .await?
                }
                Err(_) => claimed,
            };
            (updated, result)
        };
        self.publish_weekly_reset(updated).await;
        result.map(|_| ())
    }
}
