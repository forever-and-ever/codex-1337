//! A local picker. No server event, text or current thread supplies an action or a path.
use crate::controller::provision::Action;
use crate::controller::provision::Receipt;
use crate::tui::FrameRequester;
use codex_config::land_access::Skills;
use codex_config::land_access::Workers;
use std::time::Instant;
use tokio::sync::oneshot::error::TryRecvError;

#[cfg(test)]
mod tests;

use super::ChatWidget;
use super::slash_dispatch::SlashCommandDispatchSource;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::ListSelectionView;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::TextArea;
use crate::bottom_pane::popup_consts::picker_hint_line_for_keymap;
use crate::controller::access;
use crate::controller::provision;
use crate::controller::provision::Git;
use crate::controller::provision::Request;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListKeymap;
use crate::render::renderable::Renderable;
use codex_app_server_client::SshAlias;
use codex_app_server_client::land;
use codex_config::land_access::Access;
use codex_config::land_access::LandAccess;
use codex_config::land_access::Tools;
use codex_http_client::disclosure::Scope;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::io;
use std::path::Path;

impl ChatWidget {
    /// The transcript is prepared before the terminal reserves the Host row.
    /// Share it only with a status surface that can reserve the first cells.
    pub(crate) fn host_footer(
        &self,
        area: Rect,
        frame: &mut crate::custom_terminal::Frame<'_>,
    ) -> (Rect, u16) {
        let viewport = frame.area();
        if !codex_install_context::host_session::active() || area.bottom() <= viewport.bottom() {
            return (area, 0);
        }
        frame.host_badge = Some(self.access_badge());
        if self.has_active_view()
            || self.is_read_only_view()
            || self.bottom_pane.status_line_content().is_none()
        {
            return (area.intersection(viewport), 0);
        }
        (
            area,
            crate::host_session::status_start(frame.host_badge.as_deref()).saturating_sub(area.x),
        )
    }

    pub(super) fn open_lands(&mut self, source: SlashCommandDispatchSource) {
        let Some(entries) = land::installations() else {
            return;
        };
        if source != SlashCommandDispatchSource::Live {
            return;
        }
        let catalog = Catalog {
            lands: entries
                .iter()
                .map(|entry| Land {
                    label: entry.label(),
                    local_id: entry.local_land().map(SshAlias::as_str),
                })
                .collect(),
            store: access::desktop(),
            endpoint: Path::new("/operator/create-land"),
            frames: self.frame_requester.clone(),
        };
        self.bottom_pane.show_view(Box::new(Lands::new(
            catalog,
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        )));
    }
}

struct Land<'a> {
    label: &'a str,
    local_id: Option<&'a str>,
}

struct Catalog<'a> {
    lands: Vec<Land<'a>>,
    store: access::Store<'a>,
    endpoint: &'a Path,
    frames: FrameRequester,
}

enum Page {
    Roster,
    Name,
    Waiting {
        action: Action,
        result: provision::Pending,
    },
    Ready {
        name: String,
        id: String,
    },
    Add {
        request: Request,
        available: Workers,
    },
    Edit {
        index: usize,
        original: LandAccess,
        choice: Access,
    },
}

struct Lands<'a> {
    catalog: Catalog<'a>,
    page: Page,
    picker: ListSelectionView,
    tx: AppEventSender,
    keys: ListKeymap,
}

fn row(name: impl Into<String>) -> SelectionItem {
    SelectionItem {
        name: name.into(),
        ..Default::default()
    }
}

fn preset(tools: Tools) -> &'static str {
    match tools {
        Tools::Ask => "Ask me",
        Tools::Guardian => "Approve for me",
        Tools::FullAccess => "Full Access",
        Tools::Workspace => "Workspace",
        Tools::ReadOnly => "Read Only",
    }
}

const OPTION: usize = 3;
const WORKERS: usize = OPTION + 1;

fn switches(scope: &mut Scope) -> [(&'static str, &mut bool); OPTION] {
    [
        ("ChatGPT", &mut scope.chatgpt),
        ("Claude", &mut scope.claude),
        ("OpenRouter", &mut scope.openrouter),
    ]
}

fn form(
    title: String,
    mut providers: Scope,
    mut ceiling: Scope,
    option: SelectionItem,
    depot: (&Workers, &Workers),
    skills: Option<(&Skills, &Skills)>,
    save: &str,
) -> SelectionViewParams {
    let mut items: Vec<_> = switches(&mut providers)
        .into_iter()
        .zip(switches(&mut ceiling))
        .map(|((name, enabled), (_, allowed))| {
            let value = if !*allowed {
                "Blocked by operator"
            } else if *enabled {
                "On"
            } else {
                "Off"
            };
            SelectionItem {
                is_disabled: !*allowed,
                ..row(format!("{name}: {value}"))
            }
        })
        .collect();
    items.push(option);
    let (available, selected) = depot;
    items.extend(available.iter().map(|worker| {
        let status = if selected.contains(worker) {
            "On"
        } else {
            "Off"
        };
        row(format!("Depot · {}: {status}", worker.name()))
    }));
    if let Some((available, selected)) = skills {
        items.extend(available.iter().map(|skill| {
            let status = if selected.contains(skill) {
                "On"
            } else {
                "Off"
            };
            row(format!("Skill · {}: {status}", skill.name()))
        }));
    }
    items.push(SelectionItem {
        require_explicit_confirmation: true,
        ..row(save)
    });
    SelectionViewParams {
        title: Some(title),
        require_full_confirmation: true,
        items,
        ..SelectionViewParams::picker()
    }
}

impl Catalog<'_> {
    fn roster(&self) -> SelectionViewParams {
        let mut items: Vec<_> = self
            .lands
            .iter()
            .map(|land| {
                let mut item = row(land.label);
                item.is_disabled = true;
                let description = match land.local_id.map(|id| self.store.load(id)) {
                    None => "Remote · read only".into(),
                    Some(Err(_)) => "Check access files".into(),
                    Some(Ok(None)) => "No access policy".into(),
                    Some(Ok(Some(access))) => {
                        item.is_disabled = false;
                        let mut effective = access.effective();
                        let names = switches(&mut effective.providers)
                            .into_iter()
                            .filter_map(|(name, enabled)| (*enabled).then_some(name))
                            .collect::<Vec<_>>();
                        let providers = if names.is_empty() {
                            "No providers".into()
                        } else {
                            names.join(", ")
                        };
                        format!("{providers} · {}", preset(effective.tools))
                    }
                };
                item.description = Some(description);
                item
            })
            .collect();
        items.push(row("Add land"));
        SelectionViewParams {
            title: Some("Lands".into()),
            items,
            ..SelectionViewParams::picker()
        }
    }

    fn name(&self) -> SelectionViewParams {
        let names: Vec<_> = self
            .lands
            .iter()
            .map(|land| land.label.to_owned())
            .collect();
        SelectionViewParams {
            title: Some("Add land".into()),
            is_searchable: true,
            search_editor: Some(Box::new(TextArea::new())),
            search_placeholder: Some("Land name".into()),
            query_items: Some(Box::new(move |name| {
                let problem = if names.iter().any(|label| name.eq_ignore_ascii_case(label)) {
                    Some("Name already in use".into())
                } else {
                    provision::validate(name)
                        .err()
                        .map(|error| error.to_string())
                };
                vec![SelectionItem {
                    is_disabled: problem.is_some(),
                    ..row(problem.unwrap_or_else(|| "Continue".into()))
                }]
            })),
            ..SelectionViewParams::picker()
        }
    }

    fn params(&self, page: &Page) -> SelectionViewParams {
        match page {
            Page::Roster => self.roster(),
            Page::Name => self.name(),
            Page::Waiting { action, .. } => SelectionViewParams {
                title: Some(match action {
                    Action::Create(request) => format!("Creating {}", request.name),
                    Action::Open { name, .. } => format!("Opening {name}"),
                }),
                subtitle: Some(
                    match action {
                        Action::Create(_) => {
                            "Approve on the desktop, then wait for the worker. Esc hides this view."
                        }
                        Action::Open { .. } => "Starting a new window…",
                    }
                    .into(),
                ),
                items: vec![row("Hide")],
                ..SelectionViewParams::picker()
            },
            Page::Ready { name, .. } => SelectionViewParams {
                title: Some(format!("{name} is ready")),
                subtitle: Some(format!("In a new terminal: codex --land {name}")),
                items: vec![
                    SelectionItem {
                        require_explicit_confirmation: true,
                        ..row(format!("Open {name} in a new window"))
                    },
                    row("Done"),
                ],
                ..SelectionViewParams::picker()
            },
            Page::Add { request, available } => {
                let mut params = form(
                    format!("Add land · {}", request.name),
                    request.providers.clone(),
                    Scope {
                        chatgpt: true,
                        claude: true,
                        openrouter: true,
                    },
                    row(match request.git {
                        Git::None => "Git: No credentials",
                        Git::Developer => "Git: Developer · shared repo login, own signing key",
                    }),
                    (available, &request.depot),
                    None,
                    "Create land…",
                );
                params.subtitle =
                    Some("Full Access inside an empty land. End selects Create land.".into());
                // The desktop confirms the entire plan. Keep the choices scrollable here.
                params.require_full_confirmation = false;
                params
            }
            Page::Edit {
                index,
                original,
                choice,
            } => {
                let mut params = form(
                    format!("Land access · {}", self.lands[*index].label),
                    choice.providers.clone(),
                    original.ceiling.providers.clone(),
                    SelectionItem {
                        is_disabled: original.ceiling.tools == Tools::ReadOnly,
                        ..row(match choice.tools {
                            Tools::FullAccess => {
                                "New chats: Full Access inside this land".to_owned()
                            }
                            tools => format!("New chats: {}", preset(tools)),
                        })
                    },
                    (&original.ceiling.depot, &choice.depot),
                    Some((&original.ceiling.skills, &choice.skills)),
                    "Save access",
                );
                params.subtitle = Some(
                    "Enabled providers may receive existing chats. Logins are separate.".into(),
                );
                params
            }
        }
    }
}

impl<'a> Lands<'a> {
    fn new(catalog: Catalog<'a>, tx: AppEventSender, keys: ListKeymap) -> Self {
        let mut params = catalog.roster();
        params.footer_hint = Some(picker_hint_line_for_keymap(&keys));
        let picker = ListSelectionView::new(params, tx.clone(), keys.clone());
        Self {
            catalog,
            page: Page::Roster,
            picker,
            tx,
            keys,
        }
    }

    fn rebuild(&mut self, index: usize, notice: Option<String>) {
        let mut params = self.catalog.params(&self.page);
        params.initial_selected_idx = Some(index);
        if let Some(notice) = notice {
            params.subtitle = Some(notice);
        }
        params.footer_hint = Some(picker_hint_line_for_keymap(&self.keys));
        self.picker = ListSelectionView::new(params, self.tx.clone(), self.keys.clone());
    }

    fn home(&mut self, notice: Option<String>) {
        let index = match self.page {
            Page::Edit { index, .. } => index,
            _ => self.catalog.lands.len(),
        };
        self.page = Page::Roster;
        self.rebuild(index, notice);
    }

    fn submit(&mut self, action: Action) {
        let result = action.start(self.catalog.endpoint, self.catalog.frames.clone());
        self.page = Page::Waiting { action, result };
        self.rebuild(0, None);
    }

    fn finish(&mut self, reply: io::Result<Receipt>) {
        let Page::Waiting { action, .. } = std::mem::replace(&mut self.page, Page::Roster) else {
            return;
        };
        let message = match (&action, reply) {
            (Action::Create(request), Ok(Receipt::Ready { id })) => {
                self.page = Page::Ready {
                    name: request.name.clone(),
                    id,
                };
                self.rebuild(0, None);
                return;
            }
            (Action::Open { .. }, Ok(Receipt::Opened)) => {
                self.home(None);
                return;
            }
            (_, Ok(Receipt::Error { message })) => message,
            (_, Err(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                "Desktop setup unavailable. Reopen Codex on the desktop.".into()
            }
            _ => "No confirmation. Check Agents in a new window before retrying.".into(),
        };
        match action {
            Action::Create(request) => {
                let Ok((available, _)) = self.catalog.store.depot() else {
                    self.home(Some(message));
                    return;
                };
                let button = WORKERS + available.len();
                self.page = Page::Add { request, available };
                self.rebuild(button, Some(message));
            }
            Action::Open { name, id } => {
                self.page = Page::Ready { name, id };
                self.rebuild(0, Some(message));
            }
        }
    }

    fn select(&mut self, selected: usize) -> io::Result<()> {
        let focus = match (&mut self.page, selected) {
            (Page::Roster, index) => {
                self.page = if let Some(land) = self.catalog.lands.get(index) {
                    let Some(id) = land.local_id else {
                        return Ok(());
                    };
                    let original = self
                        .catalog
                        .store
                        .load(id)?
                        .ok_or_else(|| io::Error::other("Land no longer managed"))?;
                    Page::Edit {
                        index,
                        choice: original.effective(),
                        original,
                    }
                } else {
                    Page::Name
                };
                0
            }
            (Page::Name, _) => {
                let name = self.picker.search_query().unwrap_or_default();
                provision::validate(name)?;
                let (available, depot) = self.catalog.store.depot()?;
                self.page = Page::Add {
                    available,
                    request: Request {
                        depot,
                        name: name.to_owned(),
                        providers: Scope::default(),
                        git: Git::None,
                    },
                };
                0
            }
            (
                Page::Edit {
                    original, choice, ..
                },
                index,
            ) if index
                == WORKERS + original.ceiling.depot.len() + original.ceiling.skills.len() =>
            {
                self.catalog.store.save(original, choice)?;
                let notice = if choice.providers == original.choice.providers
                    && choice.depot == original.choice.depot
                    && choice.skills == original.choice.skills
                {
                    "Saved."
                } else {
                    "Saved. Grants and skills update at the next publication."
                };
                self.home(Some(notice.into()));
                return Ok(());
            }
            (Page::Add { request, available }, index) if index == WORKERS + available.len() => {
                let action = Action::Create(request.clone());
                self.submit(action);
                return Ok(());
            }
            (Page::Ready { name, id }, 0) => {
                let action = Action::Open {
                    name: name.clone(),
                    id: id.clone(),
                };
                self.submit(action);
                return Ok(());
            }
            (Page::Waiting { .. } | Page::Ready { .. }, _) => {
                self.home(None);
                return Ok(());
            }
            (
                Page::Edit {
                    original, choice, ..
                },
                OPTION,
            ) => {
                choice.tools = match (original.ceiling.tools, choice.tools) {
                    (Tools::FullAccess, Tools::FullAccess) => Tools::Ask,
                    (Tools::FullAccess, Tools::Ask) => Tools::Guardian,
                    (Tools::FullAccess, _) => Tools::FullAccess,
                    (Tools::Workspace, Tools::ReadOnly) => Tools::Workspace,
                    _ => Tools::ReadOnly,
                };
                selected
            }
            (Page::Add { request, .. }, OPTION) => {
                request.git = match request.git {
                    Git::None => Git::Developer,
                    Git::Developer => Git::None,
                };
                selected
            }
            (
                Page::Edit {
                    original, choice, ..
                },
                index,
            ) if index >= WORKERS + original.ceiling.depot.len() => {
                if let Some(skill) = original
                    .ceiling
                    .skills
                    .iter()
                    .nth(index - WORKERS - original.ceiling.depot.len())
                    && !choice.skills.remove(skill)
                {
                    choice.skills.insert(skill.clone());
                }
                selected
            }
            (
                Page::Edit {
                    original:
                        LandAccess {
                            ceiling:
                                Access {
                                    depot: available, ..
                                },
                            ..
                        },
                    choice: Access { depot, .. },
                    ..
                }
                | Page::Add {
                    request: Request { depot, .. },
                    available,
                },
                index,
            ) if index >= WORKERS => {
                if let Some(worker) = available.iter().nth(index - WORKERS)
                    && !depot.remove(worker)
                {
                    depot.insert(worker.clone());
                }
                selected
            }
            (
                Page::Edit {
                    choice: Access { providers, .. },
                    ..
                }
                | Page::Add {
                    request: Request { providers, .. },
                    ..
                },
                index,
            ) => {
                if let Some((_, enabled)) = switches(providers).into_iter().nth(index) {
                    *enabled = !*enabled;
                }
                selected
            }
        };
        self.rebuild(focus, None);
        Ok(())
    }
}

impl BottomPaneView for Lands<'_> {
    fn keymap_contexts(&self) -> KeymapContextSet {
        self.picker.keymap_contexts()
    }

    fn accepts_input_when_disconnected(&self) -> bool {
        true
    }

    fn pre_draw_tick(&mut self, _now: Instant) -> bool {
        let Page::Waiting { result, .. } = &mut self.page else {
            return false;
        };
        let reply = match result.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Closed) => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
            Ok(reply) => reply,
        };
        self.finish(reply);
        true
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        self.picker.handle_key_event(key);
        if self.picker.is_complete() && !matches!(self.page, Page::Roster) {
            self.home(None);
        } else if let Some(selected) = self.picker.take_last_selected_index()
            && let Err(error) = self.select(selected)
        {
            self.home(Some(format!("Could not update land: {error}")));
        }
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        self.picker.handle_paste(pasted)
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.picker.on_ctrl_c()
    }

    fn is_complete(&self) -> bool {
        self.picker.is_complete()
    }
}

impl Renderable for Lands<'_> {
    fn desired_height(&self, width: u16) -> u16 {
        self.picker.desired_height(width)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        self.picker.render(area, buf);
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        self.picker.cursor_pos(area)
    }
}
