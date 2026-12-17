//! One reserve per personal login. Stream headers and passive usage reads
//! share a balance; neither an old poll nor a model-specific limit can lift a stop.
use super::AccountRequestProcessor;
use super::quota::QuotaCapability;
use super::quota_cache::QuotaFreshness;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::WeeklyReserveChangedNotification;
use codex_app_server_protocol::WeeklyReserveParams;
use codex_app_server_protocol::WeeklyReserveResponse;
use codex_login::auth::weekly_reserve::Admission;
use codex_login::auth::weekly_reserve::WeeklyReserve;
use codex_protocol::protocol::RateLimitSnapshot;
use std::collections::BTreeMap;
use std::fs::File;
use std::future::Future;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::PoisonError;
use std::sync::RwLock;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::time::Instant;

type Floors = BTreeMap<String, u8>;

#[derive(Clone, Copy)]
struct Balance {
    received: Instant,
    resets_at: i64,
    used: f64,
}

#[derive(Default)]
struct OpenAiLedger {
    floors: Floors,
    balances: BTreeMap<String, Balance>,
}

impl OpenAiLedger {
    fn admission(&self, id: &str) -> Admission {
        let Some(&percent) = self.floors.get(id) else {
            return Admission::Open;
        };
        let Some(balance) = self.balances.get(id) else {
            return Admission::Unavailable;
        };
        if balance.resets_at <= chrono::Utc::now().timestamp()
            // The shared reader cools down for 60 seconds after a successful
            // poll. Allow for publication between this observation and that timer.
            || balance.received.elapsed() >= Duration::from_secs(65)
        {
            return Admission::Unavailable;
        }
        let stop = f64::from(100 - percent);
        if balance.used >= stop {
            Admission::Blocked { percent }
        } else if balance.used >= stop - 1.0 {
            Admission::Finish { percent }
        } else {
            Admission::Open
        }
    }
}

pub(super) struct OpenAiStore {
    home: PathBuf,
    ledger: RwLock<io::Result<OpenAiLedger>>,
}

fn read(home: &Path) -> io::Result<Floors> {
    let bytes = match std::fs::read(home.join("weekly-reserve.openai.json")) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Floors::new()),
        Err(err) => return Err(err),
    };
    let floors: Floors = serde_json::from_slice(&bytes)?;
    if floors.values().any(|percent| !(1..=100).contains(percent)) {
        return Err(io::Error::other("Invalid weekly reserve"));
    }
    Ok(floors)
}

impl OpenAiStore {
    pub(super) fn open(home: PathBuf) -> Arc<Self> {
        let ledger = read(&home).map(|floors| OpenAiLedger {
            floors,
            ..OpenAiLedger::default()
        });
        Arc::new(Self {
            home,
            ledger: RwLock::new(ledger),
        })
    }

    pub(super) fn observe(
        &self,
        id: &str,
        snapshot: &RateLimitSnapshot,
        poll_started: Option<Instant>,
    ) {
        if snapshot.limit_id.as_deref() != Some("codex") {
            return;
        }
        let Some(window) = snapshot
            .primary
            .iter()
            .chain(&snapshot.secondary)
            .find(|w| w.window_minutes == Some(10_080))
        else {
            return;
        };
        let Some(resets_at) = window.resets_at else {
            return;
        };
        let used = window.used_percent;
        if !used.is_finite() || used < 0.0 || resets_at <= chrono::Utc::now().timestamp() {
            return;
        }
        let mut state = self.ledger.write().unwrap_or_else(PoisonError::into_inner);
        if let Ok(ledger) = state.as_mut()
            && ledger
                .balances
                .get(id)
                .is_none_or(|old| match poll_started {
                    // A fresh usage read can confirm a credit reset in the same window.
                    Some(started) => started >= old.received,
                    // A delayed stream from before the stop cannot give quota back.
                    None => {
                        old.resets_at < resets_at
                            || (old.resets_at == resets_at && used >= old.used)
                    }
                })
        {
            ledger.balances.insert(
                id.to_owned(),
                Balance {
                    received: Instant::now(),
                    resets_at,
                    used,
                },
            );
        }
    }

    fn admission(&self, id: &str) -> Admission {
        self.ledger
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(Admission::Unavailable, |ledger| ledger.admission(id))
    }

    fn percent(&self, id: &str) -> Result<Option<u8>, JSONRPCErrorError> {
        self.ledger
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|ledger| ledger.floors.get(id).copied())
            .map_err(|e| internal_error(format!("Cannot read weekly reserve: {e}")))
    }

    // The file lock also covers requests still finishing after client disconnect.
    fn set(&self, id: String, percent: u8) -> io::Result<bool> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.home.join("weekly-reserve.openai.lock"))?;
        lock.lock()?;
        let mut floors = read(&self.home)?;
        let previous = if percent == 0 {
            floors.remove(&id)
        } else {
            floors.insert(id, percent)
        };
        let file = NamedTempFile::new_in(&self.home)?;
        serde_json::to_writer(&file, &floors)?;
        file.as_file().sync_all()?;
        file.persist(self.home.join("weekly-reserve.openai.json"))?;
        {
            let mut state = self.ledger.write().unwrap_or_else(PoisonError::into_inner);
            match state.as_mut() {
                Ok(ledger) => ledger.floors = floors,
                Err(_) => {
                    *state = Ok(OpenAiLedger {
                        floors,
                        ..OpenAiLedger::default()
                    });
                }
            }
        }
        File::open(&self.home)?.sync_all()?;
        Ok(previous.unwrap_or_default() != percent)
    }
}

impl WeeklyReserve for AccountRequestProcessor {
    fn enabled(&self) -> bool {
        !self
            .weekly_reserve
            .ledger
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_ok_and(|ledger| ledger.floors.is_empty())
    }

    fn observe(&self, payer: &str, snapshot: &RateLimitSnapshot) {
        self.weekly_reserve.observe(payer, snapshot, None);
    }

    fn admission<'a>(
        &'a self,
        payer: &'a str,
    ) -> Pin<Box<dyn Future<Output = Admission> + Send + 'a>> {
        Box::pin(async move {
            match self.weekly_reserve.admission(payer) {
                Admission::Unavailable => {
                    let _ = self
                        .quota_reader()
                        .read_openai(
                            payer.to_owned(),
                            QuotaCapability::Passive,
                            QuotaFreshness::Cached,
                        )
                        .await;
                    self.weekly_reserve.admission(payer)
                }
                decision => decision,
            }
        })
    }
}

impl AccountRequestProcessor {
    fn supports_weekly_reserve(&self) -> bool {
        let config = self.scoped_config.as_ref().unwrap_or(&self.config);
        config.model_provider.requires_openai_auth && self.scoped_provider_account.is_none()
    }

    pub(super) fn weekly_reserve_percent(&self, account_id: Option<&str>) -> Option<u8> {
        if !self.supports_weekly_reserve() {
            return None;
        }
        let id = account_id?;
        // A damaged policy must not prevent the user from signing in or switching accounts.
        self.weekly_reserve.percent(id).unwrap_or_else(|error| {
            tracing::warn!(error = %error.message, "cannot display weekly reserve");
            None
        })
    }

    pub(crate) async fn weekly_reserve(
        &self,
        params: WeeklyReserveParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let scoped = Box::pin(
            self.for_account_scope(params.thread_id.as_deref(), params.new_thread.as_ref()),
        )
        .await?;
        if !scoped.supports_weekly_reserve() {
            return Err(invalid_request(
                "/reserve is available only for saved ChatGPT logins.",
            ));
        }
        let id = scoped
            .auth_manager
            .selected_account_id()
            .ok_or_else(|| invalid_request("Select a saved ChatGPT login to use /reserve."))?;
        if params
            .expected_account_id
            .as_ref()
            .is_some_and(|expected| *expected != id)
        {
            return Err(invalid_request(
                "The selected login changed. Check /status and retry /reserve.",
            ));
        }
        if params.percent.is_some()
            && let Some(thread_id) = params.thread_id
        {
            let thread_id = codex_protocol::ThreadId::from_string(&thread_id)
                .map_err(|error| invalid_request(error.to_string()))?;
            let thread = self
                .thread_manager
                .get_thread(thread_id)
                .await
                .map_err(|error| invalid_request(error.to_string()))?;
            if thread.pending_account_id().is_some()
                || thread.auth_manager().selected_account_id().as_ref() != Some(&id)
            {
                return Err(invalid_request(
                    "Wait for the account switch before changing /reserve.",
                ));
            }
        }
        let store = Arc::clone(&self.weekly_reserve);
        let percent = match params.percent {
            Some(percent) if percent > 100 => {
                return Err(invalid_request("Reserve must be between 0 and 100%."));
            }
            Some(percent) => {
                let changed = tokio::task::spawn_blocking(move || store.set(id, percent))
                    .await
                    .map_err(|e| internal_error(e.to_string()))?
                    .map_err(|e| internal_error(format!("Cannot save weekly reserve: {e}")))?;
                if changed {
                    self.outgoing
                        .send_server_notification(ServerNotification::WeeklyReserveChanged(
                            WeeklyReserveChangedNotification {},
                        ))
                        .await;
                }
                percent
            }
            None => store.percent(&id)?.unwrap_or_default(),
        };
        Ok(Some(WeeklyReserveResponse { percent }.into()))
    }
}
