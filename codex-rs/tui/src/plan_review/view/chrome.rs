use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::Clear;
use ratatui::widgets::StatefulWidgetRef;
use ratatui::widgets::Widget;

use crate::history_cell::sanitize_user_text;

use super::ReviewNote;
use super::changes::Changes;
use super::interaction::Editor;
use super::interaction::NoteList;
use super::interaction::Target;
use super::paint::Presentation;

#[derive(Clone, Copy)]
pub(super) enum Hints<'a> {
    Plan {
        presentation: Presentation,
        has_changes: bool,
    },
    Changes(&'a Changes),
    Reply,
    Notes,
    Discard(&'a super::Discard),
    Editor,
}

pub(super) fn surround(
    area: Rect,
    buf: &mut Buffer,
    count: usize,
    purpose: &super::Purpose,
    notice: Option<&str>,
    hints: Option<Hints<'_>>,
) -> Rect {
    let horizontal = u16::from(area.width > 4);
    let area = Rect {
        x: area.x + horizontal,
        width: area.width.saturating_sub(horizontal * 2),
        ..area
    };
    let title = if purpose.is_reply() {
        "Reply annotations"
    } else {
        "Plan review"
    };
    let heading = format!(
        "{title} · {count} {}",
        if count == 1 { "note" } else { "notes" }
    );
    let mut header = vec![heading.bold()];
    match &hints {
        Some(Hints::Plan {
            presentation,
            has_changes,
        }) => {
            if *has_changes {
                header.push("   d: changes".dim());
            }
            header.push(format!("   {}", presentation.switch_hint()).dim());
        }
        Some(Hints::Changes(changes)) => {
            header.push(format!("   {} · d: full plan", changes.heading()).dim());
        }
        _ => {}
    }
    Line::from(header).render(row(area, 0), buf);

    let hints = match hints {
        Some(Hints::Plan { .. }) => [
            "Shift+arrows: select · Enter: add/edit · Drag, then right-click: add".into(),
            "Tab: notes · Ctrl+S: send all · Esc: close · Click a note: edit".into(),
        ],
        Some(Hints::Changes(changes)) => changes.hints(),
        Some(Hints::Reply) => [
            "Shift+arrows: select · Enter: add/edit · Drag, then right-click: add".into(),
            "Tab: notes · Ctrl+Enter: add to draft · Esc: close".into(),
        ],
        Some(Hints::Notes) if purpose.is_reply() => [
            "↑/↓: select · Enter: edit · →: jump to text".into(),
            "Delete: remove note · Ctrl+Enter: add to draft · Esc: back".into(),
        ],
        Some(Hints::Discard(discard)) => [
            match discard {
                super::Discard::Batch => "Discard all reply notes?",
                super::Discard::Edit(_) => "Discard changes to this note?",
            }
            .into(),
            "Enter: discard · Esc: keep editing".into(),
        ],
        Some(Hints::Notes) => [
            "↑/↓: select · Enter: edit · →: jump to text".into(),
            "Delete: remove note · Esc: back to plan".into(),
        ],
        Some(Hints::Editor) => [
            "Enter: save · Shift+Enter: newline · Esc: cancel".into(),
            String::new(),
        ],
        None => [String::new(), String::new()],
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

pub(super) fn notes(
    body: Rect,
    buf: &mut Buffer,
    list: &mut NoteList,
    notes: &[ReviewNote],
    document: &super::Document,
) {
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
                safe_line(document.quote(note.range.clone(), &note.quote), panel.width),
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
    document: &super::Document,
    notes: &[ReviewNote],
) -> Option<(u16, u16)> {
    let (title, quote) = match editor.target() {
        Target::New(range) => (
            "Add note",
            markdown
                .get(range.clone())
                .map(|source| document.quote(range.clone(), source)),
        ),
        Target::Existing(id) => (
            "Edit note",
            notes
                .iter()
                .find(|note| note.id == *id)
                .map(|note| document.quote(note.range.clone(), &note.quote)),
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
