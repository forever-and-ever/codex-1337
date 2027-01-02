//! One local draft. Cells derive their authority from the same snapshot
//! that the controller rechecks before replacing lands.toml.
use super::Catalog;
use super::access;
use super::preset;
use super::switches;
use crate::style::accent_style;
use crate::style::secondary_text_style;
use crate::style::selection_style;
use codex_config::land_access::Access;
use codex_config::land_access::LandAccess;
use codex_config::land_access::Settings;
use codex_config::land_access::Skill;
use codex_config::land_access::Tools;
use codex_config::land_access::Worker;
use codex_config::land_access::instructions::Desktop;
use codex_config::land_access::instructions::Document;
use codex_config::land_access::instructions::Library;
use codex_config::land_access::instructions::Policy;
use codex_http_client::disclosure::Scope;
use crossterm::event::KeyCode;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::BorderType;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;
use std::collections::BTreeSet;
use std::io;

#[derive(Clone)]
enum Row {
    Provider(usize, &'static str),
    Review,
    Worker(Worker),
    Instruction(Document),
    Skill(Skill),
}

impl Row {
    fn labels(&self) -> (&'static str, &str) {
        match self {
            Self::Provider(_, name) => ("Provider", name),
            Self::Review => ("Review", "New chats"),
            Self::Worker(worker) => ("Depot", worker.name()),
            Self::Instruction(doc) => ("Prompt", doc.name()),
            Self::Skill(skill) => ("Skill", skill.name()),
        }
    }
}

struct Draft {
    original: LandAccess,
    choice: Access,
}

enum Target {
    Land(Box<Draft>),
    Desktop(Desktop),
    Defaults,
    Unmanaged(&'static str),
}

struct Column {
    label: String,
    target: Target,
}

#[derive(Clone, Copy)]
enum Value {
    On(bool),
    Inherited(bool),
    Review(Tools),
    Locked(&'static str),
}

impl Value {
    fn cell(self) -> &'static str {
        match self {
            Self::On(true) => "●",
            Self::On(false) => "·",
            Self::Inherited(true) => "◉",
            Self::Inherited(false) => "○",
            Self::Locked(_) => "–",
            Self::Review(Tools::FullAccess) => "Full",
            Self::Review(Tools::Guardian) => "Auto",
            Self::Review(Tools::Ask) => "Ask",
            Self::Review(Tools::Workspace) => "Work",
            Self::Review(Tools::ReadOnly) => "Read",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::On(true) => "On",
            Self::On(false) => "Off",
            Self::Inherited(true) => "Default: on",
            Self::Inherited(false) => "Default: off",
            Self::Review(tools) => preset(tools),
            Self::Locked(reason) => reason,
        }
    }
}

impl Target {
    fn value(&self, row: &Row, policy: &Policy) -> Value {
        match (self, row) {
            (Self::Unmanaged(reason), _) => Value::Locked(reason),
            (Self::Defaults, Row::Instruction(doc)) => Value::On(policy.defaults.contains(doc)),
            (Self::Desktop(mode), Row::Skill(skill)) => {
                Value::On(policy.desktop(*mode).skills.contains(skill))
            }
            (Self::Land(land), Row::Provider(i, _)) => {
                if *switches(&mut land.original.ceiling.providers.clone())[*i].1 {
                    Value::On(*switches(&mut land.choice.providers.clone())[*i].1)
                } else {
                    Value::Locked("Blocked by operator")
                }
            }
            (Self::Land(land), Row::Review) => Value::Review(land.choice.tools),
            (Self::Land(land), Row::Worker(worker))
                if land.original.ceiling.depot.contains(worker) =>
            {
                Value::On(land.choice.depot.contains(worker))
            }
            (Self::Land(land), Row::Skill(skill))
                if land.original.ceiling.skills.contains(skill) =>
            {
                Value::On(land.choice.skills.contains(skill))
            }
            (Self::Land(_) | Self::Desktop(_), Row::Instruction(doc)) => {
                let choices = match self {
                    Self::Land(land) => policy.lands.get(&land.choice.id),
                    Self::Desktop(mode) => Some(&policy.desktop(*mode).instructions),
                    _ => None,
                };
                choices.and_then(|entries| entries.get(doc)).map_or_else(
                    || Value::Inherited(policy.defaults.contains(doc)),
                    |value| Value::On(*value),
                )
            }
            _ => Value::Locked("Not available"),
        }
    }

    fn toggle(&mut self, row: &Row, policy: &mut Policy, reset: bool) {
        let value = self.value(row, policy);
        if matches!(value, Value::Locked(_)) {
            return;
        }
        if let Row::Instruction(doc) = row {
            let default = policy.defaults.contains(doc);
            let choices = match self {
                Self::Defaults => {
                    if !reset {
                        flip(&mut policy.defaults, doc);
                    }
                    return;
                }
                Self::Desktop(mode) => &mut policy.desktop_mut(*mode).instructions,
                Self::Land(land) => policy.lands.entry(land.choice.id.clone()).or_default(),
                Self::Unmanaged(_) => return,
            };
            if reset || matches!(value, Value::On(v) if v != default) {
                choices.remove(doc);
            } else {
                choices.insert(doc.clone(), !default);
            }
            return;
        }
        if reset {
            return;
        }
        match (self, row) {
            (Self::Land(land), Row::Provider(i, _)) => {
                let enabled = &mut *switches(&mut land.choice.providers)[*i].1;
                *enabled = !*enabled;
            }
            (Self::Land(land), Row::Review) => {
                land.choice.tools = match (land.original.ceiling.tools, land.choice.tools) {
                    (Tools::FullAccess, Tools::FullAccess) => Tools::Ask,
                    (Tools::FullAccess, Tools::Ask) => Tools::Guardian,
                    (Tools::FullAccess, _) => Tools::FullAccess,
                    (Tools::Workspace, Tools::ReadOnly) => Tools::Workspace,
                    _ => Tools::ReadOnly,
                };
            }
            (Self::Land(land), Row::Worker(worker)) => flip(&mut land.choice.depot, worker),
            (Self::Land(land), Row::Skill(skill)) => flip(&mut land.choice.skills, skill),
            (Self::Desktop(mode), Row::Skill(skill)) => {
                flip(&mut policy.desktop_mut(*mode).skills, skill);
            }
            _ => {}
        }
    }
}

fn flip<T: Clone + Ord>(set: &mut BTreeSet<T>, item: &T) {
    if !set.remove(item) {
        set.insert(item.clone());
    }
}

pub(super) struct Matrix {
    columns: Vec<Column>,
    rows: Vec<Row>,
    library: Library,
    original: Policy,
    policy: Policy,
    col: usize,
    row: usize,
    query: Option<String>,
    pub notice: Option<String>,
}

pub(super) enum Command {
    Save,
    Add,
    Close,
    Stay,
}

impl Matrix {
    pub fn load(catalog: &Catalog<'_>) -> io::Result<Self> {
        let store = catalog.store;
        let settings = Settings::read(store.choices)?;
        let library = Library::read(store.ceilings)?;
        let policy = settings.instructions()?;
        let mut workers = BTreeSet::new();
        let mut columns = vec![];
        for land in &catalog.lands {
            let target = match land.local_id.map(|id| settings.access(store.ceilings, id)) {
                Some(Ok(original)) => {
                    workers.extend(original.ceiling.depot.iter().cloned());
                    Target::Land(Box::new(Draft {
                        choice: original.effective(),
                        original,
                    }))
                }
                Some(Err(_)) => Target::Unmanaged("Check access files"),
                None => Target::Unmanaged("Remote"),
            };
            columns.push(Column {
                label: land.label.into(),
                target,
            });
        }
        for mode in Desktop::ALL {
            columns.push(Column {
                label: format!("{mode:?}"),
                target: Target::Desktop(mode),
            });
        }
        columns.push(Column {
            label: "Default".into(),
            target: Target::Defaults,
        });
        let mut rows = switches(&mut Scope::default())
            .into_iter()
            .enumerate()
            .map(|(i, (label, _))| Row::Provider(i, label))
            .collect::<Vec<_>>();
        rows.push(Row::Review);
        rows.extend(workers.into_iter().map(Row::Worker));
        rows.extend(library.documents.iter().cloned().map(Row::Instruction));
        rows.extend(library.skills.iter().cloned().map(Row::Skill));
        Ok(Self {
            columns,
            rows,
            library,
            original: policy.clone(),
            policy,
            col: 0,
            row: 0,
            query: None,
            notice: None,
        })
    }

    fn visible(&self) -> Vec<&Row> {
        let needle = self.query.as_deref().unwrap_or_default().to_lowercase();
        self.rows
            .iter()
            .filter(|row| {
                let (section, name) = row.labels();
                needle.is_empty()
                    || section.to_lowercase().contains(&needle)
                    || name.to_lowercase().contains(&needle)
            })
            .collect()
    }

    fn changes(&self) -> Vec<(&LandAccess, &Access)> {
        self.columns
            .iter()
            .filter_map(|col| {
                let Target::Land(land) = &col.target else {
                    return None;
                };
                let key = &land.choice.id;
                (land.choice != land.original.effective()
                    || self.original.lands.get(key) != self.policy.lands.get(key))
                .then_some((&land.original, &land.choice))
            })
            .collect()
    }

    pub fn save(&self, store: access::Store<'_>) -> io::Result<()> {
        let changes = self.changes();
        let instructions =
            (self.original != self.policy).then_some((&self.library, &self.original, &self.policy));
        if !changes.is_empty() || instructions.is_some() {
            store.save(&changes, instructions)?;
        }
        Ok(())
    }

    pub fn key(&mut self, key: KeyCode) -> Command {
        self.notice = None;
        if let Some(query) = &mut self.query {
            match key {
                KeyCode::Esc => {
                    self.query = None;
                    self.row = 0;
                    return Command::Stay;
                }
                KeyCode::Backspace => {
                    query.pop();
                    self.row = 0;
                    return Command::Stay;
                }
                KeyCode::Char(c) if c != ' ' => {
                    if query.len() < 64 {
                        query.push(c);
                    }
                    self.row = 0;
                    return Command::Stay;
                }
                _ => {}
            }
        }
        let shown = self.visible();
        let last = shown.len().saturating_sub(1);
        match key {
            KeyCode::Esc => return Command::Close,
            KeyCode::Char('s' | 'S') => return Command::Save,
            KeyCode::Char('+') => {
                if self.original == self.policy && self.changes().is_empty() {
                    return Command::Add;
                }
                self.notice = Some("Save changes before adding a land.".into());
            }
            KeyCode::Char('/') => self.query = Some(String::new()),
            KeyCode::Up => self.row = self.row.saturating_sub(1),
            KeyCode::Down => self.row = (self.row + 1).min(last),
            KeyCode::PageUp => self.row = self.row.saturating_sub(8),
            KeyCode::PageDown => self.row = (self.row + 8).min(last),
            KeyCode::Home => self.row = 0,
            KeyCode::End => self.row = last,
            KeyCode::Left => self.col = self.col.saturating_sub(1),
            KeyCode::Right => self.col = (self.col + 1).min(self.columns.len() - 1),
            KeyCode::Enter | KeyCode::Char(' ' | 'r' | 'R') => {
                if let Some(row) = shown.get(self.row).copied().cloned() {
                    self.columns[self.col].target.toggle(
                        &row,
                        &mut self.policy,
                        matches!(key, KeyCode::Char('r' | 'R')),
                    );
                    self.policy
                        .lands
                        .retain(|id, row| !row.is_empty() || self.original.lands.contains_key(id));
                }
            }
            _ => {}
        }
        Command::Stay
    }

    pub fn height(&self) -> u16 {
        cells(self.rows.len().min(22) + 6)
    }

    pub fn draw(&self, frame: Rect, buf: &mut Buffer) {
        let width = frame.width.min(cells(34 + 12 * self.columns.len()));
        let height = frame.height.min(self.height());
        let area = Rect::new(
            frame.x + (frame.width - width) / 2,
            frame.y + (frame.height - height) / 2,
            width,
            height,
        );
        Clear.render(area, buf);
        let dirty = self.original != self.policy || !self.changes().is_empty();
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(if dirty {
                " Lands · unsaved ".bold()
            } else {
                " Lands ".bold()
            })
            .border_style(accent_style());
        let inner = block.inner(area);
        block.render(area, buf);
        let w = usize::from(inner.width);
        let h = usize::from(inner.height);
        if w < 20 || h < 4 {
            return;
        }
        let write = |buf: &mut Buffer, x: usize, y: usize, n: usize, text: &str, style: Style| {
            buf.set_stringn(
                inner.x + cells(x),
                inner.y + cells(y),
                text,
                n.min(w.saturating_sub(x)),
                style,
            );
        };
        let number = self.columns.len().min((w.saturating_sub(22) / 9).max(1));
        let names = (w - number * 9).min(32);
        let pitch = ((w - names) / number).min(14);
        let start = offset(self.col, number, self.columns.len());
        let shown = self.visible();
        let top = offset(self.row, h - 3, shown.len());
        for (slot, column) in self.columns.iter().skip(start).take(number).enumerate() {
            let x = names + pitch * slot;
            let style = if start + slot == self.col {
                accent_style().bold()
            } else {
                secondary_text_style()
            };
            write(
                buf,
                x,
                0,
                pitch,
                &format!("{:^pitch$}", column.label),
                style,
            );
        }
        for (y, row) in shown.iter().skip(top).take(h - 3).enumerate() {
            let (group, name) = row.labels();
            let active = top + y == self.row;
            let style = if active {
                accent_style().bold()
            } else {
                Style::default()
            };
            if y == 0 || shown[top + y - 1].labels().0 != group {
                write(buf, 0, y + 1, 8, group, secondary_text_style());
            }
            write(buf, 9, y + 1, names.saturating_sub(10), name, style);
            for (slot, col) in self.columns.iter().skip(start).take(number).enumerate() {
                let value = col.target.value(row, &self.policy);
                let style = match value {
                    _ if active && start + slot == self.col => selection_style().bold(),
                    Value::On(true) | Value::Inherited(true) => accent_style(),
                    Value::Review(_) => Style::default(),
                    _ => secondary_text_style(),
                };
                write(
                    buf,
                    names + slot * pitch,
                    y + 1,
                    pitch,
                    &format!("{:^pitch$}", value.cell()),
                    style,
                );
            }
        }
        let column = &self.columns[self.col];
        let detail = self.notice.clone().unwrap_or_else(|| {
            if let Some(query) = &self.query {
                return format!("/{query} · {} matches", shown.len());
            }
            shown.get(self.row).map_or_else(String::new, |row| {
                let name = row.labels().1;
                let cell = column.target.value(row, &self.policy);
                let value = cell.description();
                if matches!(row, Row::Provider(..)) && matches!(cell, Value::On(true)) {
                    return format!(
                        "{} · {name} · {value} · May receive existing chats",
                        column.label
                    );
                }
                format!("{} · {name} · {value}", column.label)
            })
        });
        write(buf, 0, h - 2, w, &detail, Style::default());
        let keys = if self.query.is_some() {
            "Space toggle   Esc clear filter"
        } else {
            "Space toggle   S save   + add   / filter   R inherit   Esc discard"
        };
        let line = Line::from(keys).style(secondary_text_style());
        line.render(Rect::new(inner.x, inner.bottom() - 1, inner.width, 1), buf);
    }
}

fn offset(index: usize, count: usize, len: usize) -> usize {
    index
        .saturating_sub(count / 2)
        .min(len.saturating_sub(count))
}

fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}
