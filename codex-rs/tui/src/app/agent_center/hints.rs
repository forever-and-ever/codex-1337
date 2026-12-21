//! Lay out whole shortcut hints and keep the full guide reachable below the fold.

use super::commands::Command;
use super::commands::ResolvedCommand;
use super::*;
use crate::footer_hint::shortcut;
use crate::footer_hint::wrap_hint_rows;
use crate::shortcut_help::Group;
use crate::shortcut_help::Shortcut;

const SEPARATOR: &str = "  ";

#[derive(Default)]
pub(in crate::app::agents_overview_view) struct GuideViewport {
    offset: usize,
    height: usize,
    limit: usize,
}

impl GuideViewport {
    pub(super) fn resize(&mut self, lines: usize, height: usize) -> usize {
        self.height = height;
        self.limit = lines.saturating_sub(height);
        self.offset = self.offset.min(self.limit);
        self.offset
    }

    pub(super) fn scroll(&mut self, action: ListAction) {
        self.offset = match action {
            ListAction::MoveUp => self.offset.saturating_sub(1),
            ListAction::MoveDown => self.offset.saturating_add(1),
            ListAction::PageUp => self.offset.saturating_sub(self.height),
            ListAction::PageDown => self.offset.saturating_add(self.height),
            ListAction::JumpTop => 0,
            ListAction::JumpBottom => self.limit,
            _ => unreachable!("non-navigation list action in Agents guide"),
        }
        .min(self.limit);
    }
}

pub(super) fn keys_for(entries: &[ResolvedCommand], command: Command) -> String {
    entries
        .iter()
        .filter(|entry| entry.command == command)
        .filter_map(primary)
        .collect::<Vec<_>>()
        .join("/")
}

fn primary(entry: &ResolvedCommand) -> Option<String> {
    entry.captions?;
    entry
        .hints
        .first()
        .copied()
        .map(ShortcutHint::display_label)
}

pub(super) fn footer_lines(
    mode: Mode,
    entries: &[ResolvedCommand],
    width: u16,
    limit: u16,
) -> Vec<Line<'static>> {
    fn priority(command: Command) -> u8 {
        match command {
            Command::Guide => 0,
            Command::Cancel => 1,
            Command::Activate => 2,
            Command::Move(_) => 3,
            Command::Section(_) | Command::Filter(_) => 4,
            Command::Search
            | Command::Group
            | Command::Erase
            | Command::Scope
            | Command::ArchiveList => 5,
            Command::Quit => 6,
            _ => 7,
        }
    }
    #[derive(Default)]
    struct Aliases {
        all: Vec<String>,
        primary: Vec<String>,
    }
    fn insert_unique(labels: &mut Vec<String>, label: String) {
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    let mut order: Vec<_> = entries
        .iter()
        .filter(|entry| {
            !mode.is_browse()
                || (mode == Mode::Archive
                    && matches!(entry.command, Command::Activate | Command::Cancel))
                || !matches!(
                    entry.command,
                    Command::Move(_)
                        | Command::Section(_)
                        | Command::Filter(_)
                        | Command::Activate
                        | Command::Cancel
                        | Command::Quit
                )
        })
        .filter_map(|entry| Some((priority(entry.command), entry.captions?.short, &entry.hints)))
        .collect();
    order.sort_by_key(|&(rank, _, _)| rank);
    let mut items = Vec::<(&str, Aliases)>::new();
    for (_, label, hints) in order {
        let Some(first) = hints.first() else { continue };
        let index = items
            .iter()
            .position(|(existing, _)| *existing == label)
            .unwrap_or_else(|| {
                items.push((label, Aliases::default()));
                items.len() - 1
            });
        let aliases = &mut items[index].1;
        insert_unique(&mut aliases.primary, first.display_label());
        for hint in hints {
            insert_unique(&mut aliases.all, hint.display_label());
        }
    }
    let rows = |prefer_all| {
        wrap_hint_rows(
            items.iter().filter_map(|(label, keys)| {
                let hint = shortcut(&keys.all.join("/"), label);
                if prefer_all && hint.width() <= usize::from(width) {
                    return Some(hint);
                }
                let hint = shortcut(&keys.primary.join("/"), label);
                if hint.width() <= usize::from(width) {
                    Some(hint)
                } else if matches!(*label, "all shortcuts" | "back") {
                    let key = &keys.primary[0];
                    let compact = shortcut(
                        key,
                        if *label == "all shortcuts" {
                            "help"
                        } else {
                            "back"
                        },
                    );
                    Some(if compact.width() <= usize::from(width) {
                        compact
                    } else {
                        Line::from(crate::key_hint::key_label_spans(key))
                    })
                } else {
                    None
                }
            }),
            width,
            SEPARATOR.len(),
            Line::width,
        )
    };
    let mut lines = rows(true);
    if lines.len() > usize::from(limit) {
        lines = rows(false);
    }
    lines.truncate(usize::from(limit));
    lines
        .into_iter()
        .filter(|row| !row.is_empty())
        .map(|row| {
            let mut line = Line::default();
            for hint in row {
                if !line.spans.is_empty() {
                    line.push_span(SEPARATOR);
                }
                line.extend(hint.spans);
            }
            line
        })
        .collect()
}

pub(super) fn guide_lines(
    entries: &[ResolvedCommand],
    state: &AgentsOverviewViewState,
    keymap: &crate::keymap::RuntimeKeymap,
    width: u16,
) -> Vec<Line<'static>> {
    let mut groups = [Vec::<(&str, Vec<String>)>::new(), Vec::new(), Vec::new()];
    for entry in entries {
        let Some(captions) = entry.captions else {
            continue;
        };
        let group = match entry.command {
            Command::Move(_)
            | Command::Section(_)
            | Command::Activate
            | Command::Cancel
            | Command::Quit => 0,
            Command::Filter(_)
            | Command::Search
            | Command::Group
            | Command::Scope
            | Command::ArchiveList => 1,
            Command::Guide | Command::Erase => continue,
            _ => 2,
        };
        let rows = &mut groups[group];
        if !entry.hints.is_empty() {
            let index = rows
                .iter()
                .position(|(label, _)| *label == captions.long)
                .unwrap_or_else(|| {
                    rows.push((captions.long, Vec::new()));
                    rows.len() - 1
                });
            let keys = &mut rows[index].1;
            for hint in &entry.hints {
                let key = hint.display_label();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
    }
    if !state.browser.archived
        && state.browser.intent == crate::app::thread_browser::HistoryAction::Resume
    {
        use crate::app::chat_marks;
        for (group, key, label) in [
            (0, chat_marks::JUMP, "Jump to marked chat"),
            (2, chat_marks::MARK, "Set or clear mark"),
        ] {
            if chat_marks::available(keymap, state.center_keymap_contexts(), key) {
                groups[group].push((label, vec![format!("{} a–z", key.display_label())]));
            }
        }
    }
    let [navigate, view, tasks] = ["Navigate", "View", "Tasks"];
    let groups = [(navigate, 0), (view, 1), (tasks, 2)].map(|(title, index)| Group {
        title,
        entries: groups[index]
            .iter()
            .map(|(action, keys)| Shortcut {
                key: keys.join("/"),
                action,
            })
            .collect(),
    });
    let mut lines = vec!["Task shortcuts".bold().into(), Line::default()];
    lines.extend(crate::shortcut_help::group_lines(groups, width));
    crate::wrapping::word_wrap_lines(lines, usize::from(width.max(1)))
}
