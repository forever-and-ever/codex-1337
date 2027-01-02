//! Ctrl+N browses the active connection. The dialog owns its outstanding
//! request; closing it revokes both queued actions and late replies.

use super::App;
use super::AppServerSession;
use super::agents_overview::AGENTS_OVERVIEW_VIEW_ID;
use super::turn_submissions::SubmissionFailure;
use super::turn_submissions::ui_requests::UiRequestHandle;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::backend_id::BackendId;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::ViewPresentation;
use crate::chatwidget::file_browser::Action;
use crate::chatwidget::file_browser::Branch;
use crate::chatwidget::file_browser::Browser;
use crate::chatwidget::file_browser::Entry;
use crate::chatwidget::file_browser::FilePointer;
use crate::chatwidget::file_browser::Read;
use crate::chatwidget::file_browser::Status;
use crate::keymap::KeymapContextSet;
use crate::render::renderable::Renderable;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::FsGetMetadataParams;
use codex_app_server_protocol::FsGetMetadataResponse;
use codex_app_server_protocol::FsReadDirectoryParams;
use codex_app_server_protocol::FsReadDirectoryResponse;
use codex_app_server_protocol::RequestId;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::Weak;
use std::time::Instant;
use uuid::Uuid;

const VIEW: &str = "agents-choose-directory";

#[derive(Clone, Copy, Debug)]
pub(crate) struct TaskCreationOrigin {
    backend: BackendId,
    epoch: u64,
    thread: Option<ThreadId>,
}

impl TaskCreationOrigin {
    pub(super) fn capture(app: &App, server: &AppServerSession) -> Self {
        Self {
            backend: server.backend_id(),
            epoch: app.server_operations.epoch(),
            thread: app.current_displayed_thread_id(),
        }
    }

    pub(super) fn matches(self, app: &App, server: &AppServerSession) -> bool {
        !app.reconnect.offline
            && self.backend == server.backend_id()
            && self.epoch == app.server_operations.epoch()
            && self.thread == app.current_displayed_thread_id()
    }
}

#[derive(Debug)]
pub(crate) enum TaskDirectoryRequest {
    Open(BackendId),
    Visit(Visit),
}

#[derive(Debug)]
pub(crate) struct Visit {
    origin: TaskCreationOrigin,
    dialog: Weak<Mutex<State>>,
}

enum Lookup {
    List(Read),
    Check(PathBuf),
}

impl Lookup {
    fn label(&self) -> &'static str {
        match self {
            Self::List(_) => "Opening folder…",
            Self::Check(_) => "Checking folder…",
        }
    }
}

enum Reply {
    Listing(Branch),
    Checked(AbsolutePathBuf, FsGetMetadataResponse),
}

enum Phase {
    Ready,
    Queued(Lookup),
    Pending(&'static str, UiRequestHandle),
    Error(String),
}

impl Phase {
    fn busy(&self) -> bool {
        matches!(self, Self::Queued(_) | Self::Pending(..))
    }

    fn failed(error: &SubmissionFailure) -> Self {
        let message = match error {
            SubmissionFailure::Rejected(TypedRequestError::Server { source, .. }) => {
                crate::controller::visible(&source.message).to_owned()
            }
            SubmissionFailure::TimedOut => "Folder lookup timed out.".into(),
            SubmissionFailure::Cancelled => "Folder lookup cancelled.".into(),
            _ => error.to_string(),
        };
        Self::Error(message)
    }
}

struct State {
    tree: Browser,
    phase: Phase,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Phase::Pending(_, handle) = &self.phase {
            handle.cancel();
        }
    }
}

struct TaskFolders {
    origin: TaskCreationOrigin,
    tx: AppEventSender,
    title: String,
    pointer: FilePointer,
    state: Arc<Mutex<State>>,
    done: bool,
}

impl TaskFolders {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn input(&mut self, f: impl FnOnce(&mut Browser) -> Option<Action>) {
        let mut state = self.state();
        if state.phase.busy() {
            return;
        }
        state.phase = Phase::Ready;
        let lookup = match f(&mut state.tree) {
            None => return,
            Some(Action::Back) => {
                drop(state);
                self.done = true;
                return;
            }
            Some(Action::Browse(read)) => Lookup::List(read),
            Some(Action::Choose(path)) => Lookup::Check(path),
        };
        state.phase = Phase::Queued(lookup);
        let visit = Visit {
            origin: self.origin,
            dialog: Arc::downgrade(&self.state),
        };
        self.tx
            .send(AppEvent::AgentsTaskDirectory(TaskDirectoryRequest::Visit(
                visit,
            )));
    }
}

impl BottomPaneView for TaskFolders {
    fn view_id(&self) -> Option<&'static str> {
        Some(VIEW)
    }

    fn presentation(&self) -> ViewPresentation {
        ViewPresentation::Centered
    }

    fn keymap_contexts(&self) -> KeymapContextSet {
        self.state().tree.contexts()
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press && self.state().phase.busy()
        {
            self.done = true;
        } else if key.kind != KeyEventKind::Release {
            self.input(|tree| tree.key(key));
        }
    }

    fn handle_paste(&mut self, text: String) -> bool {
        let mut state = self.state();
        if !state.phase.busy() {
            state.phase = match state.tree.paste(&text) {
                Ok(()) => Phase::Ready,
                Err(message) => Phase::Error(message.into()),
            };
        }
        true
    }

    fn pre_draw_tick(&mut self, _: Instant) -> bool {
        let Some(event) = self.pointer.take() else {
            return false;
        };
        self.input(|tree| tree.mouse(event));
        true
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.done = true;
        CancellationEvent::Handled
    }

    fn is_complete(&self) -> bool {
        self.done
    }
}

impl Renderable for TaskFolders {
    fn desired_height(&self, _: u16) -> u16 {
        self.state().tree.height()
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        let state = self.state();
        let status = match &state.phase {
            Phase::Ready => Status::Ready,
            Phase::Queued(lookup) => Status::Busy(lookup.label()),
            Phase::Pending(label, _) => Status::Busy(label),
            Phase::Error(message) => Status::Error(message),
        };
        state.tree.render(area, buf, &self.title, status);
    }

    fn cursor_pos(&self, _: Rect) -> Option<(u16, u16)> {
        self.state().tree.cursor()
    }
}

impl App {
    pub(super) fn dismiss_agents_task_directory(&mut self) {
        self.chat_widget.dismiss_bottom_pane_view(VIEW);
    }

    pub(super) fn handle_agents_task_directory(
        &mut self,
        server: &AppServerSession,
        request: TaskDirectoryRequest,
    ) {
        match request {
            TaskDirectoryRequest::Open(backend)
                if !self.reconnect.offline
                    && backend == server.backend_id()
                    && self.chat_widget.active_view_is(AGENTS_OVERVIEW_VIEW_ID) =>
            {
                self.open_agents_task_directory(server);
            }
            TaskDirectoryRequest::Visit(visit) if visit.origin.matches(self, server) => {
                self.visit_task_directory(server, visit);
            }
            _ => {}
        }
    }

    fn initial_folder(&self, server: &AppServerSession) -> PathBuf {
        if !server.uses_remote_workspace() {
            return self.config.cwd.to_path_buf();
        }
        if let Some(path) = server
            .remote_cwd_override()
            .filter(|path| path.is_absolute())
        {
            return path.to_owned();
        }
        if self.chat_widget.thread_id().is_some()
            && let Ok(path) = self.chat_widget.session_cwd().to_abs_path()
        {
            return path.to_path_buf();
        }
        self.ssh_backends
            .address(server.backend_id())
            .and_then(codex_app_server_client::SshAlias::land_directory)
            .map_or_else(|| PathBuf::from("/"), AbsolutePathBuf::to_path_buf)
    }

    fn open_agents_task_directory(&mut self, server: &AppServerSession) {
        let origin = TaskCreationOrigin::capture(self, server);
        let host = match self.ssh_backends.name(origin.backend) {
            Some(alias) => alias,
            None if server.uses_remote_workspace() => "Remote",
            None => "Local",
        };
        let root = self.initial_folder(server);
        let tree = Browser::new(
            root.clone(),
            self.keymap.clone(),
            self.chat_widget.composer_is_vim_enabled(),
        );
        let mut dialog = TaskFolders {
            origin,
            tx: self.app_event_tx.clone(),
            title: format!("New task · {host}"),
            pointer: self.chat_widget.file_pointer(VIEW),
            state: Arc::new(Mutex::new(State {
                tree,
                phase: Phase::Ready,
            })),
            done: false,
        };
        dialog.input(|_| Some(Action::Browse(Read::root(root))));
        self.chat_widget.show_bottom_pane_view(Box::new(dialog));
    }

    fn visit_task_directory(&mut self, server: &AppServerSession, visit: Visit) {
        let Visit { origin, dialog } = visit;
        let Some(owner) = dialog.upgrade() else {
            return;
        };
        let mut state = owner.lock().unwrap_or_else(PoisonError::into_inner);
        let Phase::Queued(lookup) = std::mem::replace(&mut state.phase, Phase::Ready) else {
            unreachable!("each queued visit is dispatched once");
        };
        // Never let the frontend's home or working directory resolve a remote path.
        let path = match &lookup {
            Lookup::List(read) => read.path(),
            Lookup::Check(path) => path,
        };
        let Some(path) = path
            .is_absolute()
            .then(|| AbsolutePathBuf::from_absolute_path_checked(path).ok())
            .flatten()
        else {
            state.phase = Phase::Error("Enter an absolute path.".into());
            return;
        };
        drop(state);
        let label = lookup.label();
        let handle = self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            label,
            move |handle| async move {
                let request_id = RequestId::String(Uuid::new_v4().to_string());
                if let Lookup::List(read) = lookup {
                    let response: FsReadDirectoryResponse = handle
                        .request_typed(ClientRequest::FsReadDirectory {
                            request_id,
                            params: FsReadDirectoryParams { path },
                        })
                        .await?;
                    let entries = response
                        .entries
                        .into_iter()
                        .filter(|entry| entry.is_directory)
                        .map(|entry| (Entry::Folder, entry.file_name));
                    Ok(Reply::Listing(read.listing(entries)))
                } else {
                    let metadata = handle
                        .request_typed(ClientRequest::FsGetMetadata {
                            request_id,
                            params: FsGetMetadataParams { path: path.clone() },
                        })
                        .await?;
                    Ok(Reply::Checked(path, metadata))
                }
            },
            move |app, server, result| {
                let Some(state) = dialog.upgrade() else {
                    return Ok(());
                };
                if !origin.matches(app, server) {
                    return Ok(());
                }
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                state.phase = Phase::Ready;
                match result {
                    Ok(Reply::Listing(branch)) => state.tree.attach(branch),
                    Ok(Reply::Checked(cwd, metadata)) if metadata.is_directory => {
                        drop(state);
                        if app.chat_widget.active_view_is(VIEW) {
                            app.dismiss_agents_task_directory();
                            app.app_event_tx.send(AppEvent::NewAgentsOverviewSession {
                                origin,
                                cwd: Some(cwd),
                            });
                        }
                    }
                    Ok(Reply::Checked(..)) => state.phase = Phase::Error("Not a folder.".into()),
                    Err(error) => state.phase = Phase::failed(error),
                }
                app.chat_widget.request_redraw();
                Ok(())
            },
        );
        owner.lock().unwrap_or_else(PoisonError::into_inner).phase = Phase::Pending(label, handle);
    }
}
