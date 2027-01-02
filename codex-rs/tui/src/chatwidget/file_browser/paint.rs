use super::Browser;
use super::Command;
use super::Kind;
use crate::footer_hint::Hint;
use crate::footer_hint::render_row;
use crate::key_hint::ShortcutHint;
use crate::keymap::ListAction;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::style::StatusTone;
use crate::style::accent_style;
use crate::style::secondary_text_style;
use crate::style::selection_style;
use crate::style::status_style;
use crate::text_formatting::center_truncate_path;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Block;
use ratatui::widgets::BorderType;
use ratatui::widgets::Widget;
use ratatui::widgets::WidgetRef;

#[derive(Clone, Copy)]
pub(crate) enum Status<'a> {
    Ready,
    Busy(&'a str),
    Error(&'a str),
}

#[derive(Default)]
pub(super) struct Painted {
    pub(super) targets: Vec<(Rect, Option<usize>, Command)>,
    pub(super) page: i16,
    cursor: Option<(u16, u16)>,
}

impl Painted {
    fn hints(&mut self, area: Rect, buf: &mut Buffer, hints: Vec<Hint<Command>>) {
        let hints = render_row(hints, area.width);
        hints.line.render(area, buf);
        self.targets
            .extend(hints.targets.into_iter().map(|(range, action)| {
                (
                    Rect::new(area.x + range.start, area.y, range.end - range.start, 1),
                    None,
                    action,
                )
            }));
    }
}

impl Browser {
    pub(crate) fn cursor(&self) -> Option<(u16, u16)> {
        self.painted.borrow().cursor
    }

    pub(crate) fn height(&self) -> u16 {
        u16::try_from(self.rows.len().clamp(8, 18)).unwrap_or(18) + 7
    }

    fn footer(&self, painted: &mut Painted, area: Rect, buf: &mut Buffer, status: Status<'_>) {
        use Command as Cmd;
        use ListAction as List;
        let info = Rect::new(area.x, area.y - 1, area.width, 1);
        let button = |action, key, label| Hint::Button { key, label, action };
        let binding = |action| {
            self.keys
                .list
                .primary_hint(action)
                .map(ShortcutHint::display_label)
        };
        let row = self.current().map(|i| &self.rows[i]);
        let direct = self.absolute().is_some();
        let unfiltered = self.query.text().is_empty();
        match status {
            Status::Busy(label) => {
                Line::from(label)
                    .style(secondary_text_style())
                    .render(info, buf);
                Line::from("Esc Cancel").render(area, buf);
                painted.targets.clear();
                painted.cursor = None;
                return;
            }
            Status::Error(message) => {
                let message =
                    Line::from(message.to_owned()).style(status_style(StatusTone::Attention));
                truncate_line_with_ellipsis_if_overflow(message, area.width.into())
                    .render(info, buf);
            }
            Status::Ready if !direct => {
                let mut hints = Vec::new();
                if let Some(row) = row {
                    if row.kind == Kind::Folded {
                        hints.push(button(Cmd::Right, binding(List::MoveRight), "Open"));
                    } else if self.current().and_then(|i| self.first_child(i)).is_some() {
                        hints.push(button(Cmd::Right, binding(List::MoveRight), "Child"));
                    }
                    if row.depth > 0 || row.path.parent().is_some() {
                        let fold = row.kind == Kind::Open && row.depth > 0;
                        hints.push(button(
                            Cmd::Left,
                            binding(List::MoveLeft),
                            if fold { "Fold" } else { "Parent" },
                        ));
                    }
                    if unfiltered && row.depth > 0 && self.rows[0].path.parent().is_some() {
                        hints.push(button(Cmd::Parent, Some("⌫".into()), "Up a folder"));
                    }
                }
                let dots = if self.hide_dotfiles {
                    "Show dotfiles"
                } else {
                    "Hide dotfiles"
                };
                hints.push(button(Cmd::Hidden, Some("Alt+.".into()), dots));
                painted.hints(info, buf, hints);
            }
            Status::Ready => {}
        }
        let mut hints = Vec::new();
        if row.is_some() || direct {
            hints.push(button(Cmd::Choose, binding(List::Accept), "Choose"));
        }
        if direct || area.width >= 38 && row.is_some_and(|r| r.kind != Kind::File) {
            let refresh = row.is_some_and(|r| r.depth == 0);
            hints.push(button(
                Cmd::Root,
                Some("Tab".into()),
                if refresh { "Refresh" } else { "Browse" },
            ));
        }
        hints.push(button(
            Cmd::Back,
            binding(List::Cancel),
            if unfiltered { "Back" } else { "Clear" },
        ));
        painted.hints(area, buf, hints);
    }

    pub(crate) fn render(&self, area: Rect, buf: &mut Buffer, title: &str, status: Status<'_>) {
        let mut painted = self.painted.borrow_mut();
        *painted = Painted::default();
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(accent_style())
            .render(area, buf);
        if area.width < 22 || area.height < 8 {
            Line::from("Enlarge to browse")
                .render(area.inner(ratatui::layout::Margin::new(1, 1)), buf);
            return;
        }
        let width = area.width - 4;
        let line = |y| Rect::new(area.x + 2, area.y + 1 + y, width, 1);
        let count = self.visible.len();
        let end = area.height - 4;
        let page = usize::from(end - 3);
        let offset = self
            .index
            .saturating_sub(page / 2)
            .min(count.saturating_sub(page));
        painted.page = i16::try_from(page).unwrap_or(i16::MAX);
        let mark = if count > page {
            format!("{}/{count}", self.index + 1)
        } else {
            String::new()
        };
        let room = usize::from(width).saturating_sub(mark.len() + 1);
        truncate_line_with_ellipsis_if_overflow(Line::from(title.to_owned()).bold(), room)
            .render(line(0), buf);
        Line::from(mark)
            .right_aligned()
            .style(secondary_text_style())
            .render(line(0), buf);
        let row = &self.rows[self.current().unwrap_or(0)];
        let path = center_truncate_path(&row.path.display().to_string(), width.into());
        Line::from(path).style(accent_style()).render(line(1), buf);
        let field = line(2);
        buf.set_style(field, selection_style());
        if self.query.text().is_empty() {
            Line::from("Filter or enter an absolute path")
                .style(secondary_text_style())
                .render(field, buf);
        } else {
            WidgetRef::render_ref(&&self.query, field, buf);
        }
        painted.cursor = self.query.cursor_pos(field);

        for (y, i) in (3..end).zip(offset..count) {
            let index = self.visible[i];
            let row = &self.rows[index];
            let rect = line(y);
            let filtered = !self.query.text().is_empty();
            let indent = if filtered {
                0
            } else {
                2 * row.depth.min(usize::from(width / 6))
            };
            let (marker, toggle) = match row.kind {
                Kind::Folded => ("▷ ", Some(Command::Right)),
                Kind::Open if index == 0 => ("▽ ", Some(Command::Right)),
                Kind::Open => ("▽ ", Some(Command::Left)),
                Kind::File => ("  ", None),
            };
            let prefix = if self.index == i { "› " } else { "  " };
            let relative;
            let label = if filtered
                && row.depth > 1
                && let Ok(path) = row.path.strip_prefix(&self.rows[0].path)
            {
                let slash = if row.kind == Kind::File { "" } else { "/" };
                relative = format!("{}{slash}", path.display());
                &relative
            } else {
                &row.label
            };
            let label = center_truncate_path(label, usize::from(width).saturating_sub(4 + indent));
            let guide = Span::styled("│ ".repeat(indent / 2), secondary_text_style());
            let name = if row.label.starts_with('.') {
                Span::styled(label, secondary_text_style())
            } else {
                label.into()
            };
            let text = Line::from(vec![
                prefix.into(),
                guide,
                Span::styled(marker, accent_style()),
                name,
            ]);
            let hit = Rect::new(
                rect.x,
                rect.y,
                u16::try_from(text.width()).unwrap_or(width).min(width),
                1,
            );
            text.render(rect, buf);
            if self.index == i {
                buf.set_style(rect, selection_style());
            }
            if let Some(toggle) = toggle {
                let x = rect.x + 2 + u16::try_from(indent).unwrap_or_default();
                painted
                    .targets
                    .push((Rect::new(x, rect.y, 2, 1), Some(i), toggle));
            }
            painted.targets.push((hit, Some(i), Command::Choose));
        }

        let path = self.absolute();
        if count == 0 && path.is_none() {
            Line::from("No matches")
                .style(secondary_text_style())
                .render(line(3), buf);
        } else if count == 1
            && self.current() == Some(0)
            && end > 4
            && matches!(status, Status::Ready)
        {
            let note = if self.rows.len() == 1 {
                "Empty"
            } else {
                "Only hidden entries"
            };
            Line::from(note)
                .style(secondary_text_style())
                .render(line(4), buf);
        }
        self.footer(&mut painted, line(end + 1), buf, status);
    }
}
