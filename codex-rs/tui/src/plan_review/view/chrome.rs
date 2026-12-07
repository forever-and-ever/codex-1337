use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::Clear;
use ratatui::widgets::StatefulWidgetRef;
use ratatui::widgets::Widget;

use crate::history_cell::sanitize_user_text;

use super::Focus;
use super::ReviewNote;
use super::interaction::Editor;
use super::interaction::NoteList;
use super::interaction::Target;

pub(super) fn surround(
    area: Rect,
    buf: &mut Buffer,
    count: usize,
    notice: Option<&str>,
    focus: Option<&Focus>,
) -> Rect {
    let horizontal = u16::from(area.width > 4);
    let area = Rect {
        x: area.x + horizontal,
        width: area.width.saturating_sub(horizontal * 2),
        ..area
    };
    let heading = format!(
        "Plan review · {count} {}",
        if count == 1 { "note" } else { "notes" }
    );
    Line::from(heading).bold().render(row(area, 0), buf);

    let hints = match focus {
        Some(Focus::Plan) => [
            "Shift+arrows: select · Enter: add/edit · Drag, then right-click: add",
            "Tab: notes · Ctrl+S: send all · Esc: close · Click a note: edit",
        ],
        Some(Focus::Notes(_)) => [
            "↑/↓: select · Enter: edit · →: jump to text",
            "Delete: remove note · Esc: back to plan",
        ],
        Some(Focus::Editor(_)) => ["Enter: save · Shift+Enter: newline · Esc: cancel", ""],
        None => ["", ""],
    };

    let mut body = below(area, 1);
    if area.height >= 5 {
        body.height -= 3;
        for (offset, hint) in [3, 2].into_iter().zip(hints) {
            Line::from(hint)
                .dim()
                .render(row(area, area.height - offset), buf);
        }
    } else if notice.is_some() {
        body.height = body.height.saturating_sub(1);
    }
    if let Some(notice) = notice {
        Line::from(safe_line(notice, area.width))
            .bold()
            .render(row(area, area.height.saturating_sub(1)), buf);
    }
    body
}

pub(super) fn notes(body: Rect, buf: &mut Buffer, list: &mut NoteList, notes: &[ReviewNote]) {
    let panel = popup(body, buf, "Notes", 14);
    list.rows = panel;
    let height = usize::from(panel.height);
    if list.ids.is_empty() {
        Line::from("No notes yet").dim().render(panel, buf);
        return;
    }
    if height == 0 {
        return;
    }
    list.top = list
        .top
        .clamp((list.index + 1).saturating_sub(height), list.index)
        .min(list.ids.len().saturating_sub(height));
    for (offset, id) in (0..panel.height).zip(&list.ids[list.top..]) {
        if let Some(note) = notes.iter().find(|note| note.id == *id) {
            let line = Line::from(format!(
                "#{id}  {}  —  {}",
                safe_line(&note.text, panel.width),
                safe_line(&note.quote, panel.width),
            ));
            let line = if Some(*id) == list.selected() {
                line.reversed()
            } else {
                line
            };
            line.render(row(panel, offset), buf);
        }
    }
}

pub(super) fn editor(
    body: Rect,
    buf: &mut Buffer,
    editor: &mut Editor,
    markdown: &str,
    notes: &[ReviewNote],
) -> Option<(u16, u16)> {
    let (title, quote) = match editor.target() {
        Target::New(range) => ("Add note", markdown.get(range.clone())),
        Target::Existing(id) => (
            "Edit note",
            notes
                .iter()
                .find(|note| note.id == *id)
                .map(|note| note.quote.as_str()),
        ),
    };
    let mut panel = popup(body, buf, title, 12);
    if let Some(quote) = quote
        && panel.height >= 3
    {
        Line::from(format!("“{}”", safe_line(quote, panel.width)))
            .dim()
            .render(row(panel, 0), buf);
        panel = below(panel, 2);
    }
    StatefulWidgetRef::render_ref(&&editor.field, panel, buf, &mut editor.state);
    editor.field.cursor_pos_with_state(panel, editor.state)
}

fn popup(area: Rect, buf: &mut Buffer, title: &str, max_height: u16) -> Rect {
    let width = area.width.min(76);
    let height = area.height.min(max_height);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    Clear.render(popup, buf);
    if height > 2 && width > 2 {
        let border = Block::bordered().title(title);
        let inner = border.inner(popup);
        border.render(popup, buf);
        inner
    } else {
        popup
    }
}

fn row(area: Rect, offset: u16) -> Rect {
    if offset < area.height {
        Rect::new(area.x, area.y + offset, area.width, 1)
    } else {
        Rect::default()
    }
}

fn below(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect::new(area.x, area.y + rows, area.width, area.height - rows)
}

fn safe_line(text: &str, width: u16) -> String {
    let end = text
        .char_indices()
        .nth(usize::from(width) * 4)
        .map_or(text.len(), |(i, _)| i);
    let text = sanitize_user_text(text[..end].into());
    let mut result = String::new();
    for word in text.split_whitespace() {
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(word);
    }
    result
}
