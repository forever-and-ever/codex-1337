//! Only the managed daemon watches reset credits. The durable claim precedes the POST:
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
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::SetWeeklyResetParams;
use codex_app_server_protocol::WeeklyReset;
use codex_app_server_protocol::WeeklyResetState as State;
use codex_app_server_protocol::WeeklyResetUpdate;
use codex_backend_client::Client as BackendClient;
use codex_install_context::Channel;
use codex_login::AuthManager;
use futures::StreamExt;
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
use tokio::time::Instant;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const STALE: &str = "Auto-redeem changed. Reopen the reset picker.";
const ARMED: &str = "Cancel weekly auto-redeem before using a reset manually.";

#[derive(Default, Serialize, Deserialize)]
struct Record {
    revision: u32,
    intent: Intent,
    // A reset attempt can precede the expiry window. Keep its receipt until expiry,
    // independent of subsequent arms, even if the provider still lists the credit.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    claims: HashMap<String, i64>,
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

enum Change {
    Set(Intent),
    Automatic {
        credit_id: Option<String>,
        expires_at: Option<i64>,
    },
    Manual {
        credit_id: String,
        expires_at: i64,
    },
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

    fn apply(&mut self, change: Change) -> io::Result<bool> {
        let now = chrono::Utc::now().timestamp();
        self.claims.retain(|_, at| *at > now);
        match change {
            Change::Manual {
                credit_id,
                expires_at,
            } => {
                // Exclude it from stale expiry reads without invalidating the manual
                // dialog's same-key retries. The weekly state has not changed.
                self.claims.insert(credit_id, expires_at);
                return Ok(true);
            }
            Change::Automatic {
                credit_id,
                expires_at,
            } => {
                if let (Some(id), Some(at)) = (&credit_id, expires_at)
                    && (at <= now || self.claims.insert(id.clone(), at).is_some())
                {
                    return Ok(false);
                }
                // Rescue of a different credit leaves a named weekly arm intact.
                if !matches!(&self.intent, Intent::Armed { credit_id: Some(armed), .. }
                    if Some(armed) != credit_id.as_ref())
                {
                    self.intent = Intent::Attempt(None);
                }
            }
            Change::Set(intent) => {
                if let Intent::Armed {
                    credit_id: Some(id),
                    ..
                } = &intent
                    && self.claims.contains_key(id)
                {
                    return Ok(false);
                }
                self.intent = intent;
            }
        }
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other(STALE))?;
        Ok(true)
    }
}

type Records = HashMap<String, Record>;

pub(super) struct WeeklyResets {
    home: PathBuf,
    channel: Channel,
    changed: Notify,
    dispatch: Semaphore,
}

impl WeeklyResets {
    pub(super) fn new(home: PathBuf, channel: Channel) -> Self {
        Self {
            home,
            channel,
            changed: Notify::new(),
            dispatch: Semaphore::new(1),
        }
    }

    // Manual operations are already serialized with each other by account-auth. Prevent a
    // fresh confirmation read during the POST from authorizing a second concurrent spend.
    fn admission(&self) -> Result<SemaphorePermit<'_>, JSONRPCErrorError> {
        self.dispatch
            .try_acquire()
            .map_err(|_| invalid_request("A usage reset is in progress. Check /status shortly."))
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
        self.update(previous, Change::Set(intent)).await
    }

    async fn update(
        self: &Arc<Self>,
        previous: WeeklyReset,
        change: Change,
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
            if record.view(previous.account_id.clone()) != previous || !record.apply(change)? {
                return Ok(None);
            }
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
        credit_id: Option<&str>,
    ) -> Result<Option<SemaphorePermit<'_>>, JSONRPCErrorError> {
        if let Some(store) = &self.weekly_resets
            && authority.auth_manager.selected_account_id().is_some()
        {
            let previous = authority
                .weekly
                .as_ref()
                .ok_or_else(|| invalid_request(STALE))?;
            let admission = store.admission()?;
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
            if let Some(id) = credit_id
                && let Some(expires_at) = authority
                    .credits
                    .credits
                    .iter()
                    .flatten()
                    .find(|credit| credit.id == id)
                    .and_then(|credit| credit.expires_at)
            {
                store
                    .update(
                        previous.clone(),
                        Change::Manual {
                            credit_id: id.to_owned(),
                            expires_at,
                        },
                    )
                    .await?;
            }
            return Ok(Some(admission));
        }
        Ok(None)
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
                            .redeemable_resets(chrono::Utc::now().timestamp())
                            .into_iter()
                            .find(|credit| credit.id == id)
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
            // Only the user's own settings can authorize unattended spends. Never a
            // repository's config, a thread override or a staging daemon sharing logins.
            let safe_expiry = store.channel == Channel::Production
                && match codex_config::read_account_preferences(&store.home).await {
                    Ok(preferences) => preferences.is_some_and(|p| p.reset_safe_expiry),
                    Err(error) => {
                        tracing::warn!(%error, "Cannot read reset expiry preference");
                        false
                    }
                };
            let mut sweep_at = Instant::now();
            loop {
                let sweep = safe_expiry && Instant::now() >= sweep_at;
                if sweep {
                    sweep_at = Instant::now() + Duration::from_mins(2);
                }
                let watching = processor
                    .poll_resets(&store, sweep)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "Cannot load weekly resets");
                        true
                    });
                tokio::select! {
                    () = store.changed.notified() => {},
                    () = tokio::time::sleep(Duration::from_mins(1)), if watching => {},
                    () = tokio::time::sleep_until(sweep_at), if safe_expiry => {},
                }
            }
        })))
    }

    async fn poll_resets(&self, store: &Arc<WeeklyResets>, sweep: bool) -> io::Result<bool> {
        let mut records = store.snapshots().await?;
        let mut ids = records
            .iter()
            .filter(|(_, record)| matches!(record.intent, Intent::Armed { .. }))
            .map(|(id, _)| id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let watching = !ids.is_empty();
        if sweep {
            let manager = Arc::clone(&self.auth_manager);
            match tokio::task::spawn_blocking(move || manager.saved_accounts()).await? {
                Ok(accounts) => ids.extend(accounts.into_iter().map(|account| account.id)),
                Err(error) => tracing::warn!(%error, "Cannot enumerate saved reset accounts"),
            }
        }
        futures::stream::iter(ids)
            .for_each_concurrent(4, |id| {
                let record = records.remove(&id).unwrap_or_default();
                async move {
                    if let Err(error) =
                        Box::pin(self.check_weekly_reset(store, id, record, sweep)).await
                    {
                        tracing::warn!(message = %error.message, "Automatic reset check failed");
                    }
                }
            })
            .await;
        Ok(watching)
    }

    async fn check_weekly_reset(
        &self,
        store: &Arc<WeeklyResets>,
        id: String,
        record: Record,
        sweep: bool,
    ) -> Result<(), JSONRPCErrorError> {
        let mut previous = record.view(id.clone());
        let scoped = self
            .auth_manager
            .for_account(&id)
            .await
            .map_err(|e| internal_error(e.to_string()))?;
        let credentials = Self::captured_backend_credentials(&scoped)?;
        let Some((auth, factory)) = credentials.auth_with_http_client_factory().await else {
            return Ok(());
        };
        if !auth.uses_codex_backend()
            || auth.get_account_id().is_none()
            || scoped.selected_account_id().as_ref() != Some(&id)
        {
            return Err(invalid_request("Automatic reset payer mismatch."));
        }
        let config = self.load_latest_config().await;
        let client = self
            .backend_client_for_config(&config, &credentials, &auth, factory)
            .await?;

        // Use the exact credit, never a count-only fallback. No quota read is needed
        // to rescue a credit, and a stale 100% reading must not spend a second reset.
        if sweep && let Some(credits) = Self::detailed_rate_limit_reset_credits(&client).await {
            let now = chrono::Utc::now().timestamp();
            let mut attempted = false;
            for credit in credits.redeemable_resets(now) {
                let Some(at) = credit.expires_at else { break };
                if at - now >= 300 {
                    break;
                }
                if record.claims.contains_key(&credit.id) {
                    continue;
                }
                previous = self
                    .redeem_automatically(
                        store,
                        &client,
                        previous,
                        Some(credit.id.clone()),
                        Some(at),
                    )
                    .await?;
                attempted = true;
            }
            if attempted {
                return Ok(());
            }
        }
        let Intent::Armed {
            credit_id,
            expires_at,
        } = record.intent
        else {
            return Ok(());
        };
        if expires_at.is_some_and(|at| at <= chrono::Utc::now().timestamp()) {
            self.publish_weekly_reset(
                store
                    .replace(previous, Intent::Attempt(Some(Outcome::NoCredit)))
                    .await?,
            )
            .await;
            return Ok(());
        }
        let read = self
            .quota_reader_for_config(&config)
            .read_openai(id, QuotaCapability::Passive, QuotaFreshness::Refresh)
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
        if usage
            .account_id
            .as_ref()
            .is_some_and(|a| Some(a) != auth.get_account_id().as_ref())
            || usage
                .user_id
                .as_ref()
                .is_some_and(|u| Some(u) != auth.get_chatgpt_user_id().as_ref())
        {
            return Err(invalid_request("Weekly reset payer mismatch."));
        }
        self.redeem_automatically(store, &client, previous, credit_id, expires_at)
            .await?;
        Ok(())
    }

    async fn redeem_automatically(
        &self,
        store: &Arc<WeeklyResets>,
        client: &BackendClient,
        previous: WeeklyReset,
        credit_id: Option<String>,
        expires_at: Option<i64>,
    ) -> Result<WeeklyReset, JSONRPCErrorError> {
        let permit = store
            .dispatch
            .acquire()
            .await
            .map_err(|e| internal_error(e.to_string()))?;
        let claimed = store
            .update(
                previous,
                Change::Automatic {
                    credit_id: credit_id.clone(),
                    expires_at,
                },
            )
            .await?;
        let result =
            Self::spend_reset(client, &Uuid::new_v4().to_string(), credit_id.as_deref()).await;
        let updated = match result {
            Ok(outcome) if claimed.state != State::Armed => {
                store
                    .replace(claimed, Intent::Attempt(Some(outcome)))
                    .await?
            }
            Ok(_) => claimed,
            Err(error) => {
                tracing::warn!(message = %error.message, "Automatic reset outcome unknown");
                claimed
            }
        };
        drop(permit);
        self.publish_weekly_reset(updated.clone()).await;
        Ok(updated)
    }
}
