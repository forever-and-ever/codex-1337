//! Only the live terminal can turn a path suggestion into a family grant.
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use codex_host_access::Draft;
use codex_host_access::Family;
use codex_host_access::Grant;
use codex_install_context::host_session;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::task::AbortOnDropHandle;

#[cfg(test)]
mod tests;

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::ListSelectionView;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::TextArea;
use crate::bottom_pane::popup_consts::picker_hint_line_for_keymap;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListKeymap;
use crate::render::renderable::Renderable;

pub(crate) fn listen(tx: &AppEventSender) -> Option<AbortOnDropHandle<()>> {
    host_session::active().then(|| {
        let mut notices = codex_host_access::subscribe();
        let tx = tx.clone();
        AbortOnDropHandle::new(tokio::spawn(async move {
            while !matches!(notices.recv().await, Err(RecvError::Closed)) {
                tx.send(AppEvent::HostAccessRequested);
            }
        }))
    })
}

impl ChatWidget {
    fn file_family(&self) -> Option<Family> {
        codex_host_access::family(&self.thread_id()?.to_string()).ok()
    }

    pub(super) fn access_badge(&self) -> String {
        let family = self.file_family();
        let count = family.and_then(Family::count).unwrap_or_default();
        let unit = if count == 1 { "path" } else { "paths" };
        let alert = if family.is_some_and(Family::waiting) {
            " /access?"
        } else {
            ""
        };
        format!(" HOST {count} {unit}{alert} ")
    }

    pub(crate) fn open_access(&mut self, notice: bool) {
        if !host_session::active() {
            return;
        }
        let Some(family) = self.file_family() else {
            if !notice {
                self.add_info_message("Send the first message before sharing files.".into(), None);
            }
            return;
        };
        if notice && (!family.waiting() || self.has_active_view() || !self.composer_is_empty()) {
            self.frame_requester.schedule_frame();
            return;
        }
        match Editor::new(
            family,
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        ) {
            Ok(view) => self.bottom_pane.show_view(Box::new(view)),
            Err(error) => self.add_error_message(format!("Cannot open /access: {error}")),
        }
    }
}

#[derive(Clone)]
struct Choice {
    alias: String,
    path: Option<PathBuf>,
    write: bool,
}

#[derive(Clone)]
enum Page {
    Table,
    Browse(Choice, PathBuf),
    File(Choice),
    Alias(Choice),
    Review,
}

#[derive(Clone)]
enum Select {
    Show(Page),
    Stage(Choice),
    Alias(Choice),
    Remove(String),
    Apply,
    Stop,
    Decline,
    Close,
}

struct Rows {
    params: SelectionViewParams,
    actions: Vec<Select>,
}

impl Rows {
    fn new(title: impl Into<String>) -> Self {
        Self {
            params: SelectionViewParams {
                title: Some(title.into()),
                ..SelectionViewParams::picker()
            },
            actions: Vec::new(),
        }
    }

    fn add(&mut self, name: impl Into<String>, info: Option<String>, action: Select) {
        self.params.items.push(SelectionItem {
            name: name.into(),
            description: info,
            require_explicit_confirmation: matches!(action, Select::Apply | Select::Stage(_)),
            ..Default::default()
        });
        self.actions.push(action);
    }

    fn back(&mut self) {
        self.add("Back", None, Select::Show(Page::Table));
    }

    fn grant(&mut self, alias: &str, grant: &Grant, prefix: &str) {
        let choice = Choice {
            alias: alias.to_owned(),
            path: Some(grant.path().to_path_buf()),
            write: grant.writable(),
        };
        let kind = if grant.tree() { "tree" } else { "file" };
        self.add(
            format!("{prefix}/files/{alias} · {kind} · {}", mode(choice.write)),
            Some(grant.path().display().to_string()),
            Select::Show(Page::File(choice)),
        );
    }
}

fn mode(write: bool) -> &'static str {
    if write { "read/write" } else { "read-only" }
}

fn home() -> PathBuf {
    host_session::picker_root()
        .unwrap_or(Path::new("/"))
        .to_path_buf()
}

fn suggestion(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        Some(path.to_owned())
    } else {
        path.strip_prefix("~")
            .ok()
            .and_then(|suffix| std::env::home_dir().map(|p| p.join(suffix)))
    }
}

fn table(draft: &Draft) -> Rows {
    let mut rows = Rows::new(format!(
        "Host files · family {:.8}",
        draft.family().to_string()
    ));
    rows.params.subtitle =
        Some("All forks, asides and workers · ChatGPT / OpenRouter · Esc defers a request".into());
    let running = draft.running();
    if running != 0 {
        rows.add(
            format!("Stop running actions ({running})"),
            Some("All family commands in this window, including earlier grants".into()),
            Select::Stop,
        );
    }
    for row in draft.suggestions() {
        let choice = Choice {
            alias: row.alias.clone(),
            path: row.path.as_deref().and_then(suggestion),
            write: !row.read_only,
        };
        let staged = draft.grants().contains_key(&row.alias);
        rows.add(
            format!(
                "{} /files/{} · {}",
                if staged { "Review" } else { "Requested" },
                row.alias,
                mode(choice.write)
            ),
            Some(format!(
                "Model: {:?} · {:?}",
                row.reason,
                row.path.as_deref().unwrap_or("choose a path")
            )),
            Select::Show(Page::File(choice)),
        );
    }
    rows.add(
        "Add a file or folder",
        None,
        Select::Show(Page::Browse(
            Choice {
                alias: String::new(),
                path: None,
                write: true,
            },
            home(),
        )),
    );
    for (alias, grant) in draft.grants() {
        let prefix = if draft.original().get(alias) == Some(grant) {
            ""
        } else {
            "+ "
        };
        rows.grant(alias, grant, prefix);
    }
    for (alias, grant) in draft.original() {
        if !draft.grants().contains_key(alias) {
            rows.grant(alias, grant, "− ");
        }
    }
    rows.add(
        "Review changes",
        Some("Private /work · Python 3, Bash and basic tools · no network".into()),
        Select::Show(Page::Review),
    );
    if !draft.suggestions().is_empty() {
        rows.add(
            "Decline request",
            Some("Discard all staged changes".into()),
            Select::Decline,
        );
    }
    rows
}

fn browse(choice: &Choice, dir: &Path) -> Result<Rows> {
    let mut rows = Rows::new(dir.display().to_string());
    rows.params.is_searchable = true;
    rows.params.search_placeholder = Some("Filter".into());
    let mut entries = Vec::new();
    for entry in dir.read_dir()? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !(kind.is_dir() || kind.is_file()) || name.chars().any(char::is_control) {
            continue;
        }
        entries.push((kind.is_file(), name));
    }
    entries.sort_unstable();
    if let Some(parent) = dir.parent() {
        rows.add(
            "../",
            None,
            Select::Show(Page::Browse(choice.clone(), parent.to_owned())),
        );
    }
    let selected = |path: PathBuf| {
        let mut target = choice.clone();
        target.path = Some(path);
        if target.alias.is_empty() {
            target
                .path
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|s| s.to_str())
                .unwrap_or("shared")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                .take(48)
                .collect::<String>()
                .trim_start_matches('.')
                .clone_into(&mut target.alias);
            if target.alias.is_empty() {
                "shared".clone_into(&mut target.alias);
            }
        }
        Select::Show(Page::File(target))
    };
    rows.add(
        "Select this folder",
        Some("Includes future files, excludes nested mounts".into()),
        selected(dir.to_owned()),
    );
    for (file, name) in entries {
        let path = dir.join(&name);
        if file {
            rows.add(name, None, selected(path));
        } else {
            rows.add(
                format!("{name}/"),
                None,
                Select::Show(Page::Browse(choice.clone(), path)),
            );
        }
    }
    Ok(rows)
}

fn file(draft: &Draft, choice: &Choice) -> Rows {
    let mut rows = Rows::new(format!("/files/{}", choice.alias));
    rows.params.subtitle = choice.path.as_ref().map(|p| p.display().to_string());
    rows.back();
    rows.add(
        "Browse",
        None,
        Select::Show(Page::Browse(choice.clone(), home())),
    );
    rows.add(
        "Change alias",
        None,
        Select::Show(Page::Alias(choice.clone())),
    );
    let mut other = choice.clone();
    other.write = !choice.write;
    rows.add(
        format!("Access: {}", mode(choice.write)),
        Some(format!("Switch to {}", mode(other.write))),
        Select::Show(Page::File(other)),
    );
    if let Some(path) = &choice.path {
        rows.add(
            "Stage this path",
            Some(path.display().to_string()),
            Select::Stage(choice.clone()),
        );
    }
    if let Some(grant) = draft.grants().get(&choice.alias) {
        rows.add(
            "Remove access",
            Some(grant.path().display().to_string()),
            Select::Remove(choice.alias.clone()),
        );
        match draft.exclusions(grant) {
            Ok(cuts) => {
                for cut in cuts {
                    rows.add(
                        format!("Excluded: {}", cut.display()),
                        None,
                        Select::Show(Page::File(choice.clone())),
                    );
                }
            }
            Err(error) => {
                rows.params.subtitle = Some(format!("{} · {error}", grant.path().display()));
            }
        }
    }
    rows
}

fn review(draft: &Draft) -> Rows {
    let mut rows = Rows::new("Review family access");
    rows.params.subtitle = Some("Trees include future files, not nested mounts. Writes may affect programs you run. Revoking stops new actions only; interrupt running commands to stop them.".into());
    rows.params.require_full_confirmation = true;
    rows.back();
    for (alias, old) in draft.original() {
        if draft.grants().get(alias) != Some(old) {
            rows.grant(alias, old, "− ");
        }
    }
    for (alias, new) in draft.grants() {
        if draft.original().get(alias) != Some(new) {
            rows.grant(alias, new, "+ ");
        }
    }
    let dirty = draft.original() != draft.grants();
    if dirty || !draft.suggestions().is_empty() {
        rows.add(
            if dirty {
                "Apply to family"
            } else {
                "Keep current grants and answer"
            },
            None,
            Select::Apply,
        );
    } else {
        rows.add("No changes", None, Select::Close);
    }
    rows
}

struct Editor {
    tx: AppEventSender,
    keys: ListKeymap,
    family: Family,
    draft: Option<Draft>,
    table_page: bool,
    picker: ListSelectionView,
    actions: Vec<Select>,
}

impl Editor {
    fn new(family: Family, tx: AppEventSender, keys: ListKeymap) -> Result<Self> {
        let draft = family.review()?;
        let mut rows = table(&draft);
        rows.params.footer_hint = Some(picker_hint_line_for_keymap(&keys));
        Ok(Self {
            picker: ListSelectionView::new(rows.params, tx.clone(), keys.clone()),
            actions: rows.actions,
            tx,
            keys,
            family,
            draft: Some(draft),
            table_page: true,
        })
    }

    fn show(&mut self, page: &Page, notice: Option<String>) -> Result<()> {
        let Some(draft) = &self.draft else {
            return Ok(());
        };
        let mut rows = match page {
            Page::Table => table(draft),
            Page::File(choice) => file(draft, choice),
            Page::Browse(choice, dir) => browse(choice, dir)?,
            Page::Review => review(draft),
            Page::Alias(choice) => {
                let mut rows = Rows::new("Alias under /files");
                rows.params.is_searchable = true;
                rows.params.search_editor = Some(Box::new(TextArea::new()));
                rows.params.initial_search_query = Some(choice.alias.clone());
                rows.params.query_items = Some(Box::new(|_| {
                    vec![SelectionItem {
                        name: "Use this alias".into(),
                        ..Default::default()
                    }]
                }));
                rows.actions.push(Select::Alias(choice.clone()));
                rows
            }
        };
        self.table_page = matches!(page, Page::Table);
        if let Some(text) = notice {
            rows.params.subtitle = Some(text);
        }
        rows.params.footer_hint = Some(picker_hint_line_for_keymap(&self.keys));
        self.picker = ListSelectionView::new(rows.params, self.tx.clone(), self.keys.clone());
        self.actions = rows.actions;
        Ok(())
    }

    fn choose(&mut self, index: usize) -> Result<()> {
        let Some(action) = self.actions.get(index).cloned() else {
            return Ok(());
        };
        let Some(draft) = self.draft.as_mut() else {
            return Ok(());
        };
        match action {
            Select::Show(page) => self.show(&page, None),
            Select::Alias(mut choice) => {
                self.picker
                    .search_query()
                    .unwrap_or_default()
                    .clone_into(&mut choice.alias);
                self.show(&Page::File(choice), None)
            }
            Select::Stage(choice) => {
                draft.select(
                    &choice.alias,
                    choice.path.as_deref().context("Choose a path first.")?,
                    choice.write,
                )?;
                self.show(
                    &Page::Table,
                    Some("Staged · choose Review changes to apply.".into()),
                )
            }
            Select::Remove(alias) => {
                draft.remove(&alias);
                self.show(
                    &Page::Table,
                    Some("Removal staged · choose Review changes to apply.".into()),
                )
            }
            Select::Stop => {
                self.family.stop();
                self.show(&Page::Table, Some("Stop requested.".into()))
            }
            Select::Apply => self.draft.take().context("No decision.")?.apply(),
            Select::Decline => self.draft.take().context("No request.")?.decline(),
            Select::Close => {
                self.draft = None;
                Ok(())
            }
        }
    }
}

impl BottomPaneView for Editor {
    fn keymap_contexts(&self) -> KeymapContextSet {
        self.picker.keymap_contexts()
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        self.picker.handle_key_event(key);
        let result = if self.picker.is_complete() && !self.table_page {
            self.show(&Page::Table, None)
        } else if let Some(index) = self.picker.take_last_selected_index() {
            self.choose(index)
        } else {
            return;
        };
        if let Err(error) = result {
            if self.draft.is_none() {
                self.draft = self.family.review().ok();
            }
            if self.draft.is_some() {
                let _ = self.show(&Page::Table, Some(error.to_string()));
            }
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
        self.draft.is_none() || self.picker.is_complete()
    }
}

impl Renderable for Editor {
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
