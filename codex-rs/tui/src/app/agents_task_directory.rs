//! The Agents directory picker only offers and validates paths on the task's host.

use super::App;
use super::AppServerSession;
use super::agents_overview::AGENTS_OVERVIEW_VIEW_ID;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_event::AppEvent;
use crate::backend_id::BackendId;
use crate::bottom_pane::SelectionAction;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionSecondaryAction;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::TextArea;
use crate::bottom_pane::popup_consts::picker_hint_line_for_keymap;
use crate::key_hint;
use crate::keymap::ListKeymap;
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
use ratatui::style::Stylize;
use std::collections::BTreeSet;
use std::path::Path;
use uuid::Uuid;

const CHOOSE_DIRECTORY_VIEW: &str = "agents-choose-directory";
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

#[derive(Clone, Copy, Debug)]
pub(crate) enum DirectoryAction {
    Browse,
    Choose,
}

enum DirectoryReply {
    Contents(Vec<Folder>),
    Metadata(FsGetMetadataResponse),
}

struct Folder {
    name: String,
    path: AbsolutePathBuf,
    action: DirectoryAction,
}

impl Folder {
    fn known(path: AbsolutePathBuf) -> Self {
        Self {
            name: path.display().to_string(),
            path,
            action: DirectoryAction::Choose,
        }
    }
}

fn contents(cwd: AbsolutePathBuf, response: FsReadDirectoryResponse) -> Vec<Folder> {
    let mut children = response
        .entries
        .into_iter()
        .filter_map(|entry| {
            let name = entry.file_name;
            let suffix = Path::new(&name);
            if !entry.is_directory
                || suffix.file_name()? != suffix.as_os_str()
                || name.chars().any(char::is_control)
            {
                return None;
            }
            Some(Folder {
                name: format!("{name}/"),
                path: cwd.join_literal(suffix),
                action: DirectoryAction::Choose,
            })
        })
        .collect::<Vec<_>>();
    children.sort_by_cached_key(|child| (child.name.starts_with('.'), child.name.to_lowercase()));
    let parent = cwd.parent().map(|path| Folder {
        name: "../  Parent folder".into(),
        path,
        action: DirectoryAction::Browse,
    });
    let here = Folder {
        name: "./  This folder".into(),
        path: cwd,
        action: DirectoryAction::Choose,
    };
    std::iter::once(here)
        .chain(parent)
        .chain(children)
        .collect()
}

fn directory_choices(
    origin: TaskCreationOrigin,
    folders: Vec<Folder>,
    keymap: &ListKeymap,
) -> impl Fn(&str) -> Vec<SelectionItem> + use<> {
    let choices = folders
        .into_iter()
        .map(|folder| (folder.name.to_lowercase(), folder))
        .collect::<Vec<_>>();
    let browse = [
        key_hint::plain(KeyCode::Tab),
        key_hint::ctrl(KeyCode::Char('o')),
    ]
    .into_iter()
    .find(|key| {
        let (code, modifiers) = key.parts();
        keymap.action_for(KeyEvent::new(code, modifiers)).is_none()
    });
    let mut hint = picker_hint_line_for_keymap(keymap);
    if let Some(key) = browse {
        hint.push_span(" · ".dim());
        hint.push_span(key);
        hint.push_span(" browse".dim());
    }
    move |query| {
        let row = |folder: &Folder| {
            let visit = |action| -> SelectionAction {
                let path = folder.path.clone();
                Box::new(move |tx| {
                    tx.send(AppEvent::AgentsTaskDirectory(TaskDirectoryRequest::Visit(
                        origin,
                        action,
                        path.clone(),
                    )));
                })
            };
            SelectionItem {
                name: folder.name.clone(),
                secondary_action: browse.map(|key| SelectionSecondaryAction {
                    key,
                    footer_hint: hint.clone(),
                    action: visit(DirectoryAction::Browse),
                }),
                actions: vec![visit(folder.action)],
                dismiss_on_select: true,
                ..Default::default()
            }
        };
        // Never expand '~' against the frontend's home for a remote task.
        let typed = if Path::new(query).is_absolute() {
            AbsolutePathBuf::from_absolute_path_checked(query)
                .ok()
                .map(Folder::known)
        } else {
            None
        };
        let filter = query.to_lowercase();
        let mut items = typed
            .iter()
            .map(row)
            .chain(
                choices
                    .iter()
                    .filter(|(key, folder)| {
                        typed.as_ref().is_none_or(|typed| typed.path != folder.path)
                            && key.contains(&filter)
                    })
                    .map(|(_, folder)| row(folder)),
            )
            .collect::<Vec<_>>();
        if items.is_empty() {
            items.push(SelectionItem {
                name: "No matches · enter an absolute path".into(),
                is_disabled: true,
                ..Default::default()
            });
        }
        items
    }
}

#[derive(Debug)]
pub(crate) enum TaskDirectoryRequest {
    Open(BackendId),
    Visit(TaskCreationOrigin, DirectoryAction, AbsolutePathBuf),
}

impl App {
    pub(super) fn dismiss_agents_task_directory(&mut self) {
        for id in [CHOOSE_DIRECTORY_VIEW, CHECKING_DIRECTORY_VIEW] {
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
            TaskDirectoryRequest::Visit(origin, action, cwd) if origin.matches(self, server) => {
                self.visit_task_directory(server, origin, action, cwd);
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
        let current = if server.uses_remote_workspace() {
            server
                .remote_cwd_override()
                .filter(|path| path.is_absolute())
                .and_then(|path| AbsolutePathBuf::from_absolute_path_checked(path).ok())
        } else {
            Some(self.config.cwd.clone())
        };
        let mut known: BTreeSet<_> = self
            .agents_overview
            .threads
            .iter()
            .filter(|(id, _)| !self.agents_overview.hidden_threads.contains(id))
            .filter_map(|(_, thread)| thread.as_ref())
            .filter(|thread| thread.parent_thread_id.is_none() && !thread.ephemeral)
            .filter_map(|thread| thread.cwd.to_inferred_abs_path())
            .collect();
        if let Some(path) = &current {
            known.remove(path);
        }
        let mut folders = current
            .into_iter()
            .chain(known)
            .map(Folder::known)
            .collect::<Vec<_>>();
        if folders.is_empty()
            && let Ok(root) = AbsolutePathBuf::from_absolute_path_checked("/")
        {
            folders.push(Folder {
                name: "Browse /".into(),
                path: root,
                action: DirectoryAction::Browse,
            });
        }
        self.show_task_folders(origin, None, folders);
    }

    fn show_task_folders(
        &mut self,
        origin: TaskCreationOrigin,
        directory: Option<String>,
        folders: Vec<Folder>,
    ) {
        let mut editor = TextArea::new_single_line();
        editor.set_keymap_bindings(&self.keymap);
        if self.chat_widget.composer_is_vim_enabled() {
            editor.set_vim_enabled(/*enabled*/ true);
            editor.enter_vim_insert_mode();
        }
        self.chat_widget.show_selection_view(SelectionViewParams {
            view_id: Some(CHOOSE_DIRECTORY_VIEW),
            title: Some(self.task_directory_title(origin)),
            on_cancel: if directory.is_some() {
                Some(Box::new(move |tx| {
                    tx.send(AppEvent::AgentsTaskDirectory(TaskDirectoryRequest::Open(
                        origin.backend,
                    )));
                }))
            } else {
                None
            },
            subtitle: directory,
            search_placeholder: Some("Filter folders or enter an absolute path".into()),
            search_editor: Some(Box::new(editor)),
            query_items: Some(Box::new(directory_choices(
                origin,
                folders,
                &self.keymap.list,
            ))),
            is_searchable: true,
            ..SelectionViewParams::picker()
        });
    }

    fn visit_task_directory(
        &mut self,
        server: &AppServerSession,
        origin: TaskCreationOrigin,
        action: DirectoryAction,
        cwd: AbsolutePathBuf,
    ) {
        let name = cwd.display().to_string();
        let path = cwd.clone();
        let label = match action {
            DirectoryAction::Choose => "Checking folder…",
            DirectoryAction::Browse => "Opening folder…",
        };
        let request = self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::ReadOnly,
            label,
            move |handle| async move {
                let request_id = RequestId::String(Uuid::new_v4().to_string());
                match action {
                    DirectoryAction::Choose => handle
                        .request_typed(ClientRequest::FsGetMetadata {
                            request_id,
                            params: FsGetMetadataParams { path },
                        })
                        .await
                        .map(DirectoryReply::Metadata),
                    DirectoryAction::Browse => handle
                        .request_typed(ClientRequest::FsReadDirectory {
                            request_id,
                            params: FsReadDirectoryParams { path: path.clone() },
                        })
                        .await
                        .map(|response| DirectoryReply::Contents(contents(path, response))),
                }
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
                    Ok(DirectoryReply::Contents(folders)) => {
                        app.show_task_folders(origin, Some(cwd.display().to_string()), folders);
                    }
                    Ok(DirectoryReply::Metadata(metadata)) if metadata.is_directory => {
                        app.app_event_tx.send(AppEvent::NewAgentsOverviewSession {
                            origin,
                            cwd: Some(cwd),
                        });
                    }
                    Ok(DirectoryReply::Metadata(_)) => {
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
            title: Some(label.into()),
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
