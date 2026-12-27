//! Browser actions never attach a conversation just to inspect it or restore its archive.

use std::fmt;
use std::sync::PoisonError;
use std::time::Duration;

use codex_app_server_client::AppServerClient;
use codex_app_server_client::RemoteAppServerEndpoint;
use codex_app_server_client::TypedRequestError;
use color_eyre::Result;
use tokio::time::timeout;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

use super::HistoryAction;
use crate::AppServerTarget;
use crate::app::App;
use crate::app::agents_overview_backends::AgentsOverviewThread;
use crate::app::agents_overview_backends::connect_inventory;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::ThreadParamsMode;
use crate::history_cell::ImagePathOrigin;
use crate::legacy_core::config::Config;
use crate::multi_agents::AgentMetadata;
use crate::pager_overlay::Overlay;
use crate::thread_transcript::RawReasoningVisibility;
use crate::thread_transcript::TranscriptCells;
use crate::thread_transcript::load_session_transcript;
use crate::tui::Tui;

const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Selection {
    key: AgentsOverviewThread,
    generation: Uuid,
}

struct PreviewJob {
    id: Uuid,
    selection: Selection,
    _task: AbortOnDropHandle<()>,
}

struct RestoreJob {
    id: Uuid,
    key: AgentsOverviewThread,
    // A sent restore cannot be recalled. Movement only withdraws the request to open it.
    pending_open: Option<Selection>,
}

#[path = "unload.rs"]
mod unload;

#[path = "side_chats.rs"]
mod side_chats;

#[derive(Default)]
pub(in crate::app) struct BrowserThreadActions {
    sides: Option<side_chats::SideChats>,
    preview: Option<PreviewJob>,
    restore: Option<RestoreJob>,
    unload: Option<unload::UnloadJob>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowserActivity {
    Sides(AgentsOverviewThread),
    NoSides(AgentsOverviewThread),
    Preview(AgentsOverviewThread),
    Restore(AgentsOverviewThread),
    Unload(AgentsOverviewThread),
}

impl BrowserActivity {
    pub(crate) const fn key(self) -> AgentsOverviewThread {
        match self {
            Self::Sides(key)
            | Self::NoSides(key)
            | Self::Preview(key)
            | Self::Restore(key)
            | Self::Unload(key) => key,
        }
    }

    pub(in crate::app) fn blocks(self, key: AgentsOverviewThread) -> bool {
        matches!(self, Self::Preview(target) | Self::Restore(target) | Self::Unload(target) if target == key)
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Sides(_) => "Loading side chats…",
            Self::NoSides(_) => "No saved side chats",
            Self::Preview(_) => "Loading transcript…",
            Self::Restore(_) => "Restoring…",
            Self::Unload(_) => "Unloading…",
        }
    }
}

#[derive(Debug)]
pub(crate) enum Completion {
    Sides {
        id: Uuid,
        result: Result<Vec<codex_app_server_protocol::Thread>, String>,
    },
    Preview {
        id: Uuid,
        result: Result<BrowserPreview, String>,
    },
    Unload {
        id: Uuid,
        result: Result<(), String>,
    },
    Restore {
        id: Uuid,
        result: RestoreResult,
    },
    Viewed {
        key: AgentsOverviewThread,
        generation: Uuid,
        unread: bool,
    },
}

pub(crate) struct BrowserPreview {
    cells: TranscriptCells,
    painted: Option<Box<dyn FnOnce() + Send>>,
}

impl fmt::Debug for BrowserPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserPreview").finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) enum RestoreResult {
    Restored,
    Failed(String),
    Unconfirmed(String),
}

enum Source {
    Active(Box<AppServerSession>),
    Observer {
        endpoint: RemoteAppServerEndpoint,
        mode: ThreadParamsMode,
    },
}

impl Source {
    async fn connect(self, key: AgentsOverviewThread) -> Result<AppServerSession> {
        match self {
            Self::Active(server) => Ok(*server),
            Self::Observer { endpoint, mode } => {
                let client = connect_inventory(endpoint).await?;
                Ok(AppServerSession::new(
                    key.backend,
                    AppServerClient::Remote(client),
                    mode,
                ))
            }
        }
    }
}

impl App {
    fn browser_action_selection(&self) -> Option<Selection> {
        if self.overlay.is_some() {
            return None;
        }
        let key = self.browser_thread_selected()?;
        let generation = self
            .agents_overview
            .view_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .browser
            .generation;
        Some(Selection { key, generation })
    }

    fn browser_action_source(
        &self,
        server: &AppServerSession,
        key: AgentsOverviewThread,
    ) -> Result<Source> {
        if key.backend == server.backend_id() && !self.reconnect.offline {
            return Ok(Source::Active(Box::new(server.request_view())));
        }
        let Some(target) = self.ssh_backends.target(key.backend) else {
            color_eyre::eyre::bail!("The selected server is unavailable.");
        };
        let mode = target.thread_params_mode();
        let endpoint = match target {
            AppServerTarget::LocalDaemon { endpoint, .. }
            | AppServerTarget::Remote { endpoint } => endpoint,
            AppServerTarget::Embedded => {
                color_eyre::eyre::bail!("The selected local server is unavailable.");
            }
        };
        Ok(Source::Observer { endpoint, mode })
    }

    pub(in crate::app) fn reconcile_browser_thread_action(&mut self) {
        let selected = self.browser_action_selection();
        let present = self.agents_overview_present();
        let actions = &mut self.agents_overview.browser_actions;
        if !present {
            actions.sides = None;
        }
        if actions
            .preview
            .as_ref()
            .is_some_and(|job| Some(job.selection) != selected)
        {
            actions.preview = None;
        }
        if let Some(job) = &mut actions.restore
            && job.pending_open != selected
        {
            job.pending_open = None;
        }
        self.publish_browser_thread_action();
    }

    pub(in crate::app) fn preview_browser_thread(
        &mut self,
        server: &AppServerSession,
        key: AgentsOverviewThread,
    ) {
        let Some(selection) = self
            .browser_action_selection()
            .filter(|selected| selected.key == key)
        else {
            return;
        };
        if self.agents_overview.browser_actions.preview.is_some()
            || self.agents_overview.browser_actions.unload.is_some()
            || self.browser_thread_restoring(key)
        {
            return;
        }
        let source = match self.browser_action_source(server, key) {
            Ok(source) => source,
            Err(error) => {
                self.add_agents_overview_error(format!("Could not load transcript: {error:#}"));
                return;
            }
        };
        let tx = self.app_event_tx.clone();
        let id = Uuid::new_v4();
        let config = self.config.clone();
        let task = tokio::spawn(async move {
            let result = match timeout(
                PREVIEW_TIMEOUT,
                Box::pin(preview(source, selection, config, tx.clone())),
            )
            .await
            {
                Ok(result) => {
                    result.map_err(|error| format!("Could not load transcript: {error:#}"))
                }
                Err(_) => Err("The server took too long to load the transcript. Try again.".into()),
            };
            tx.send(AppEvent::BrowserThreadActionFinished(Completion::Preview {
                id,
                result,
            }));
        });
        self.agents_overview.browser_actions.preview = Some(PreviewJob {
            id,
            selection,
            _task: AbortOnDropHandle::new(task),
        });
        self.publish_browser_thread_action();
    }

    fn browser_thread_restoring(&self, key: AgentsOverviewThread) -> bool {
        self.agents_overview
            .browser_actions
            .restore
            .as_ref()
            .is_some_and(|job| job.key == key)
    }

    pub(in crate::app) fn restore_browser_thread(
        &mut self,
        server: &AppServerSession,
        key: AgentsOverviewThread,
    ) {
        let Some(selection) = self
            .browser_action_selection()
            .filter(|selected| selected.key == key)
        else {
            return;
        };
        let showing_archive = {
            let state = self
                .agents_overview
                .view_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.browser.archived && state.browser.intent == HistoryAction::Resume
        };
        if !showing_archive
            || self.agents_overview.browser_actions.restore.is_some()
            || self.agents_overview.browser_actions.unload.is_some()
            || self.browser_inventory_thread(key).is_none()
        {
            return;
        }
        let source = match self.browser_action_source(server, key) {
            Ok(source) => source,
            Err(error) => {
                self.add_agents_overview_error(format!("Restore not sent: {error:#}"));
                return;
            }
        };
        self.agents_overview.browser_actions.preview = None;
        let id = Uuid::new_v4();
        self.agents_overview.browser_actions.restore = Some(RestoreJob {
            id,
            key,
            pending_open: Some(selection),
        });
        self.publish_browser_thread_action();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = restore(source, key).await;
            tx.send(AppEvent::BrowserThreadActionFinished(Completion::Restore {
                id,
                result,
            }));
        });
    }

    pub(in crate::app) async fn finish_browser_thread_action(
        &mut self,
        tui: &mut Tui,
        server: &mut AppServerSession,
        completion: Completion,
    ) -> Result<()> {
        self.reconcile_browser_thread_action();
        match completion {
            Completion::Sides { id, result } => self.finish_browser_sides(id, result),
            Completion::Preview { id, result } => {
                let preview = &mut self.agents_overview.browser_actions.preview;
                if preview.as_ref().is_none_or(|job| job.id != id) {
                    return Ok(());
                }
                *preview = None;
                self.publish_browser_thread_action();
                match result {
                    Ok(preview) => self.show_browser_preview(tui, preview),
                    Err(message) => self.add_agents_overview_error(message),
                }
            }
            Completion::Viewed {
                key,
                generation,
                unread,
            } => {
                self.update_browser_inventory_unread(generation, key, unread);
                if key.backend != server.backend_id() {
                    self.refresh_agents_overview_observer(key.backend);
                }
            }
            Completion::Unload { id, result } => {
                self.finish_browser_unload(tui, server, id, result).await?;
            }
            Completion::Restore { id, result } => {
                let restore = &mut self.agents_overview.browser_actions.restore;
                let Some(job) = restore.take_if(|job| job.id == id) else {
                    return Ok(());
                };
                self.publish_browser_thread_action();
                match result {
                    RestoreResult::Restored => {
                        if job.pending_open.is_some() {
                            self.activate_browser_history(
                                tui,
                                server,
                                job.key,
                                HistoryAction::Resume,
                            );
                        }
                        self.invalidate_browser_query();
                        self.refresh_browser_history(server, false);
                    }
                    RestoreResult::Failed(message) if job.pending_open.is_some() => {
                        self.add_agents_overview_error(message);
                    }
                    RestoreResult::Unconfirmed(message) => {
                        self.invalidate_browser_query();
                        self.refresh_browser_history(server, false);
                        if job.pending_open.is_some() {
                            self.add_agents_overview_error(message);
                        }
                    }
                    RestoreResult::Failed(_) => {}
                }
            }
        }
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    fn publish_browser_thread_action(&mut self) {
        let actions = &self.agents_overview.browser_actions;
        let busy = actions
            .preview
            .as_ref()
            .map(|job| BrowserActivity::Preview(job.selection.key))
            .or_else(|| {
                actions
                    .restore
                    .as_ref()
                    .map(|job| BrowserActivity::Restore(job.key))
            })
            .or_else(|| {
                actions
                    .unload
                    .as_ref()
                    .map(|job| BrowserActivity::Unload(job.key))
            })
            .or_else(|| {
                let sides = actions.sides.as_ref()?;
                match &sides.expansion {
                    side_chats::Expansion::Loading { .. } => {
                        Some(BrowserActivity::Sides(sides.parent))
                    }
                    side_chats::Expansion::Ready(rows) if rows.is_empty() => {
                        Some(BrowserActivity::NoSides(sides.parent))
                    }
                    side_chats::Expansion::Ready(_) => None,
                }
            });
        let previous = {
            let mut state = self
                .agents_overview
                .view_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut state.browser.action, busy)
        };
        if previous != busy {
            self.chat_widget.request_redraw();
        }
    }

    fn show_browser_preview(&mut self, tui: &mut Tui, preview: BrowserPreview) {
        if let Err(error) = tui.enter_alt_screen() {
            self.add_agents_overview_error(format!("Could not display transcript: {error}"));
            return;
        }
        self.cancel_pending_key_chord();
        self.overlay = Some(
            Overlay::new_transcript_preview(
                preview.cells,
                &self.keymap,
                self.local_settings
                    .copy_on_select(&codex_terminal_detection::terminal_info()),
                self.local_settings.tui.mouse_scroll_speed.unwrap_or(1.0),
                preview.painted,
            )
            .with_copy_on_select_clear_selection(
                self.local_settings.tui.copy_on_select_clear_selection,
            ),
        );
    }
}

async fn preview(
    source: Source,
    Selection { key, generation }: Selection,
    config: Config,
    tx: AppEventSender,
) -> Result<BrowserPreview> {
    let mut server = source.connect(key).await?;
    let visibility = if config.show_raw_agent_reasoning {
        RawReasoningVisibility::Visible
    } else {
        RawReasoningVisibility::Hidden
    };
    let remote = server.uses_remote_workspace();
    let cells = load_session_transcript(
        &mut server,
        key.thread_id,
        visibility,
        (!remote).then_some(&config),
        &|_| AgentMetadata::default(),
        if remote {
            ImagePathOrigin::Remote
        } else {
            ImagePathOrigin::Local
        },
    )
    .await?;
    let painted = server
        .unread_revisions
        .remove(&key.thread_id)
        .map(move |revision| {
            Box::new(move || {
                tokio::spawn(async move {
                    match timeout(
                        REQUEST_TIMEOUT,
                        server.acknowledge_read(key.thread_id, revision),
                    )
                    .await
                    {
                        Ok(Ok(state)) => {
                            tx.send(AppEvent::BrowserThreadActionFinished(Completion::Viewed {
                                key,
                                generation,
                                unread: state.first_unread.is_some(),
                            }));
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(?key, %error, "Could not acknowledge viewed transcript");
                        }
                        Err(_) => tracing::warn!(?key, "Timed out acknowledging viewed transcript"),
                    }
                });
            }) as Box<dyn FnOnce() + Send>
        });
    Ok(BrowserPreview { cells, painted })
}

async fn restore(source: Source, key: AgentsOverviewThread) -> RestoreResult {
    let mut server = match timeout(REQUEST_TIMEOUT, source.connect(key)).await {
        Ok(Ok(server)) => server,
        Ok(Err(error)) => return RestoreResult::Failed(format!("Restore not sent: {error:#}")),
        Err(_) => {
            return RestoreResult::Failed("Restore not sent: the server did not respond.".into());
        }
    };
    match timeout(REQUEST_TIMEOUT, server.thread_unarchive(key.thread_id)).await {
        Ok(Ok(thread)) if thread.id == key.thread_id.to_string() => RestoreResult::Restored,
        Ok(Err(error))
            if matches!(
                error.downcast_ref::<TypedRequestError>(),
                Some(TypedRequestError::Server { .. })
            ) =>
        {
            RestoreResult::Failed(format!("Could not restore conversation: {error:#}"))
        }
        _ => RestoreResult::Unconfirmed(
            "Restore was not confirmed. Check the refreshed list before trying again.".into(),
        ),
    }
}
