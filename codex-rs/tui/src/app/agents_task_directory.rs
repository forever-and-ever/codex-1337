//! The Agents directory picker only offers and validates paths on the task's host.

use super::App;
use super::AppServerSession;
use super::agents_overview::AGENTS_OVERVIEW_VIEW_ID;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_event::AppEvent;
use crate::backend_id::BackendId;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::custom_prompt_view::CustomPromptView;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::FsGetMetadataParams;
use codex_app_server_protocol::FsGetMetadataResponse;
use codex_app_server_protocol::RequestId;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;

const CHOOSE_DIRECTORY_VIEW: &str = "agents-choose-directory";
const ENTER_DIRECTORY_VIEW: &str = "agents-enter-directory";

const CHECKING_DIRECTORY_VIEW: &str = "agents-checking-directory";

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
    EnterPath(TaskCreationOrigin),
    Choose(TaskCreationOrigin, DirectoryChoice),
}

#[derive(Debug)]
pub(crate) enum DirectoryChoice {
    Recent(AbsolutePathBuf),
    Entered(String),
}

impl App {
    pub(super) fn dismiss_agents_task_directory(&mut self) {
        for id in [
            CHOOSE_DIRECTORY_VIEW,
            ENTER_DIRECTORY_VIEW,
            CHECKING_DIRECTORY_VIEW,
        ] {
            self.chat_widget.dismiss_bottom_pane_view(id);
        }
    }

    pub(super) fn handle_agents_task_directory(
        &mut self,
        server: &AppServerSession,
        request: TaskDirectoryRequest,
    ) {
        // Accept only transitions emitted by the active Agents view or a child
        // that just closed after the user accepted it.
        if self.reconnect.offline || !self.chat_widget.active_view_is(AGENTS_OVERVIEW_VIEW_ID) {
            return;
        }
        match request {
            TaskDirectoryRequest::Open(backend) if backend == server.backend_id() => {
                self.open_agents_task_directory(TaskCreationOrigin::capture(self, server), server);
            }
            TaskDirectoryRequest::EnterPath(origin) if origin.matches(self, server) => {
                self.enter_agents_task_directory(origin);
            }
            TaskDirectoryRequest::Choose(origin, choice) if origin.matches(self, server) => {
                let cwd = match choice {
                    DirectoryChoice::Recent(path) => path,
                    DirectoryChoice::Entered(text) => {
                        let path = Path::new(&text);
                        // Do not let AbsolutePathBuf expand '~' using the frontend's home.
                        if !path.is_absolute() {
                            self.add_agents_overview_error("Enter an absolute folder path.".into());
                            return;
                        }
                        match AbsolutePathBuf::from_absolute_path_checked(path) {
                            Ok(path) => path,
                            Err(error) => {
                                self.add_agents_overview_error(error.to_string());
                                return;
                            }
                        }
                    }
                };
                self.check_agents_task_directory(server, origin, cwd);
            }
            _ => {}
        }
    }

    fn task_directory_title(&self, origin: TaskCreationOrigin) -> String {
        let host = match self.ssh_backends.name(origin.backend) {
            Some(alias) => alias,
            None if self.app_server_target.uses_remote_workspace() => "Remote",
            None => "Local",
        };
        format!("New task · {host}")
    }

    fn open_agents_task_directory(
        &mut self,
        origin: TaskCreationOrigin,
        server: &AppServerSession,
    ) {
        let mut threads = self
            .agents_overview
            .threads
            .iter()
            .filter(|(id, _)| !self.agents_overview.hidden_threads.contains(id))
            .filter_map(|(_, thread)| thread.as_ref())
            .filter(|thread| thread.parent_thread_id.is_none() && !thread.ephemeral)
            .collect::<Vec<_>>();
        threads.sort_unstable_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });

        let launch_directory = if server.uses_remote_workspace() {
            server
                .remote_cwd_override()
                .filter(|path| path.is_absolute())
                .and_then(|path| AbsolutePathBuf::from_absolute_path_checked(path).ok())
        } else {
            Some(self.config.cwd.clone())
        };
        let mut seen = HashSet::new();
        let mut items = threads
            .into_iter()
            .filter_map(|thread| thread.cwd.to_inferred_abs_path())
            .chain(launch_directory)
            .filter(|cwd| seen.insert(cwd.clone()))
            .map(|cwd| {
                let name = cwd.display().to_string();
                SelectionItem {
                    search_value: Some(name.clone()),
                    name,
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::AgentsTaskDirectory(TaskDirectoryRequest::Choose(
                            origin,
                            DirectoryChoice::Recent(cwd.clone()),
                        )));
                    })],
                    dismiss_on_select: true,
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            self.enter_agents_task_directory(origin);
            return;
        }
        items.insert(
            0,
            SelectionItem {
                name: "Enter an absolute path…".into(),
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::AgentsTaskDirectory(
                        TaskDirectoryRequest::EnterPath(origin),
                    ));
                })],
                dismiss_on_select: true,
                ..Default::default()
            },
        );
        self.chat_widget.show_selection_view(SelectionViewParams {
            view_id: Some(CHOOSE_DIRECTORY_VIEW),
            title: Some(self.task_directory_title(origin)),
            subtitle: Some("Choose a working directory".into()),
            is_searchable: true,
            search_placeholder: Some("Filter folders".into()),
            initial_selected_idx: Some(1),
            items,
            ..SelectionViewParams::picker()
        });
    }

    fn enter_agents_task_directory(&mut self, origin: TaskCreationOrigin) {
        let tx = self.app_event_tx.clone();
        let mut view = CustomPromptView::new(
            self.task_directory_title(origin),
            "Enter an absolute folder path".into(),
            String::new(),
            None,
            Box::new(move |text| {
                tx.send(AppEvent::AgentsTaskDirectory(TaskDirectoryRequest::Choose(
                    origin,
                    DirectoryChoice::Entered(text),
                )));
            }),
        )
        .with_view_id(ENTER_DIRECTORY_VIEW)
        .preserve_whitespace();
        view.set_keymap_bindings(&self.keymap);
        if self.chat_widget.composer_is_vim_enabled() {
            view.enable_vim_in_insert_mode();
        }
        self.chat_widget.show_bottom_pane_view(Box::new(view));
    }

    fn check_agents_task_directory(
        &mut self,
        server: &AppServerSession,
        origin: TaskCreationOrigin,
        cwd: AbsolutePathBuf,
    ) {
        let name = cwd.display().to_string();
        let path = cwd.clone();
        let request = self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            "Checking working directory",
            move |handle| async move {
                handle
                    .request_typed::<FsGetMetadataResponse>(ClientRequest::FsGetMetadata {
                        request_id: RequestId::String(Uuid::new_v4().to_string()),
                        params: FsGetMetadataParams { path },
                    })
                    .await
            },
            move |app, server, result| {
                if !origin.matches(app, server) {
                    return Ok(());
                }
                let active = app.chat_widget.active_view_is(CHECKING_DIRECTORY_VIEW);
                app.chat_widget
                    .dismiss_bottom_pane_view(CHECKING_DIRECTORY_VIEW);
                if !active {
                    return Ok(());
                }
                match result {
                    Ok(metadata) if metadata.is_directory => {
                        app.app_event_tx.send(AppEvent::NewAgentsOverviewSession {
                            origin,
                            cwd: Some(cwd),
                        });
                    }
                    Ok(_) => {
                        app.add_agents_overview_error(format!(
                            "{} is not a folder.",
                            cwd.display()
                        ));
                    }
                    Err(error) => {
                        app.add_agents_overview_error(format!(
                            "Cannot open {}: {error}",
                            cwd.display()
                        ));
                    }
                }
                Ok(())
            },
        );
        let cancel = request.clone();
        self.chat_widget.show_selection_view(SelectionViewParams {
            view_id: Some(CHECKING_DIRECTORY_VIEW),
            title: Some("Checking folder…".into()),
            subtitle: Some(name),
            items: vec![SelectionItem {
                name: "Cancel".into(),
                actions: vec![Box::new(move |_| cancel.cancel())],
                dismiss_on_select: true,
                ..Default::default()
            }],
            on_cancel: Some(Box::new(move |_| request.cancel())),
            ..SelectionViewParams::picker()
        });
    }
}
