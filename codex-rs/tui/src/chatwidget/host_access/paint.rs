//! Dialog drawing and hit testing share terminal-cell coordinates. Only
//! the middle of the sheet scrolls; the decision stays below the list.
use codex_host_access::Draft;
use codex_host_access::Row;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui::widgets::BorderType;
use ratatui::widgets::Widget;
use ratatui::widgets::WidgetRef;

use super::Action;
use super::Editor;
use super::Page;
use super::review::Review;
use super::review::Row as DiffRow;
use crate::bottom_pane::TextArea;
use crate::footer_hint::shortcut;
use crate::footer_hint::wrap_hint_rows;
use crate::key_hint::key_label_spans;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::renderable::Renderable;
use crate::style::StatusTone;
use crate::style::accent_style;
use crate::style::secondary_text_style;
use crate::style::selection_style;
use crate::style::status_style;
use crate::text_formatting::center_truncate_path;
use crate::warpaint::Figure;

fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[derive(Default)]
pub(super) struct Painted {
    pub targets: Vec<(Rect, Action)>,
    pub page: i16,
    pub max_scroll: usize,
    cursor: Option<(u16, u16)>,
}

impl Painted {
    pub(super) fn offers(&self, action: Action) -> bool {
        self.targets.iter().any(|(_, drawn)| *drawn == action)
    }
}

struct Canvas<'a> {
    inner: Rect,
    buf: &'a mut Buffer,
    hits: Painted,
}

impl Canvas<'_> {
    fn rect(&self, y: u16, x: u16, width: u16) -> Rect {
        let row = Rect::new(
            self.inner.x.saturating_add(x),
            self.inner.y.saturating_add(y),
            width,
            1,
        );
        row.intersection(self.inner)
    }

    fn line(&mut self, y: u16, line: impl Into<Line<'static>>) {
        let area = self.rect(y, 0, self.inner.width);
        truncate_line_with_ellipsis_if_overflow(line.into(), area.width.into())
            .render(area, self.buf);
    }

    fn button(&mut self, y: u16, x: u16, line: Line<'static>, action: Action) -> u16 {
        let width = cells(line.width());
        let area = self.rect(y, x, width);
        if !area.is_empty() && area.width == width {
            line.render(area, self.buf);
            self.hits.targets.push((area, action));
        }
        x + width + 2
    }

    fn input(&mut self, y: u16, x: u16, input: &TextArea) {
        let area = self.rect(y, x, self.inner.width.saturating_sub(x));
        self.buf.set_style(area, selection_style());
        WidgetRef::render_ref(&input, area, self.buf);
        self.hits.cursor = input.cursor_pos(area);
    }

    fn window(
        &mut self,
        start: u16,
        end: u16,
        count: usize,
        index: usize,
    ) -> std::ops::Range<usize> {
        let size = usize::from(end.saturating_sub(start));
        self.hits.page = i16::try_from(size).unwrap_or(i16::MAX);
        let offset = index
            .saturating_sub(size / 2)
            .min(count.saturating_sub(size));
        if count > size && size > 0 {
            let mark = format!("{}/{count}", index + 1);
            let x = self.inner.width.saturating_sub(cells(mark.len()));
            Line::from(mark)
                .style(secondary_text_style())
                .render(self.rect(0, x, self.inner.width - x), self.buf);
        }
        offset..count.min(offset + size)
    }

    fn row(&mut self, y: u16, i: usize, row: &Row, selected: bool, invalid: bool) {
        let w = self.inner.width;
        let path = target(row);
        let mode_x = w - if row.admin { 13 } else { 7 };
        let width = mode_x - if invalid { 5 } else { 3 };
        let label = center_truncate_path(&path, width.into());
        let prefix = if selected { "› " } else { "  " };
        let cell = self.rect(y, 0, width + 2);
        truncate_line_with_ellipsis_if_overflow(
            Line::from(format!("{prefix}{label}")),
            cell.width.into(),
        )
        .render(cell, self.buf);
        self.hits.targets.push((cell, Action::Choose(i)));
        if invalid {
            Line::from("!")
                .style(status_style(StatusTone::Attention))
                .render(self.rect(y, mode_x - 2, 1), self.buf);
        }
        self.button(
            y,
            mode_x,
            Line::from(row.access.label()).style(accent_style()),
            Action::Toggle(i),
        );
        if row.admin {
            self.button(
                y,
                w - 7,
                Line::from("root")
                    .style(status_style(StatusTone::Attention))
                    .bold(),
                Action::Admin(i),
            );
        }
        self.button(
            y,
            w - 2,
            Line::from("×").style(secondary_text_style()),
            Action::Remove(i),
        );
        if selected {
            self.buf.set_style(self.rect(y, 0, w), selection_style());
        }
    }

    fn note(&mut self, y: u16, input: &TextArea, editing: bool) {
        let label = shortcut("F", "Note for agent");
        let indent = cells(label.width()) + 2;
        self.line(y, label);
        let area = self.rect(y, 0, self.inner.width);
        self.hits.targets.push((area, Action::Note));
        if editing {
            self.input(y, indent, input);
        } else if !input.text().is_empty() {
            let cell = self.rect(y, indent, self.inner.width.saturating_sub(indent));
            truncate_line_with_ellipsis_if_overflow(
                Line::from(input.text().to_owned()),
                cell.width.into(),
            )
            .render(cell, self.buf);
        }
    }

    fn review(&mut self, review: &Review, request: bool, pending: bool, error: Option<&str>) {
        let w = self.inner.width;
        let end = self.inner.height - 1;
        self.line(0, "Review root changes".bold());
        let footer = end - 1;
        let mut bottom = footer;
        if let Some(error) = error {
            for line in wrapped(error, w)
                .into_iter()
                .rev()
                .take(usize::from(footer.saturating_sub(2)))
            {
                bottom -= 1;
                self.line(
                    bottom,
                    Line::from(line).style(status_style(StatusTone::Attention)),
                );
            }
        }
        let layout = review.layout(w);
        let count = layout.rows.len();
        let size = usize::from(bottom - 1);
        self.hits.max_scroll = count.saturating_sub(1);
        self.hits.page = i16::try_from(size).unwrap_or(i16::MAX);
        let offset = review.offset.min(self.hits.max_scroll);
        if count > size && w >= 40 {
            let mark = format!("{}/{count}", offset + 1);
            let x = w.saturating_sub(cells(mark.len()));
            Line::from(mark)
                .style(secondary_text_style())
                .render(self.rect(0, x, w - x), self.buf);
        }
        let mut first = true;
        for (y, row) in (1..bottom).zip(layout.rows.iter().skip(offset)) {
            let text = review.text(row);
            let line = match row {
                DiffRow::Path(..) => Line::from(text.to_owned()).style(accent_style()).bold(),
                DiffRow::Mode(i) => {
                    if let Some(mode) = review.files[*i].mode {
                        let key = if first { "M " } else { "  " };
                        let label = format!("{key}root:root {}", mode.label());
                        self.button(
                            y,
                            0,
                            Line::from(label).style(status_style(StatusTone::Attention)),
                            Action::Mode(*i),
                        );
                        first = false;
                    }
                    continue;
                }
                DiffRow::Diff(..) => {
                    let line = Line::from(text.to_owned());
                    if text.starts_with('+') {
                        line.fg(Figure::Added.color())
                    } else if text.starts_with('-') {
                        line.fg(Figure::Removed.color())
                    } else {
                        line.style(secondary_text_style())
                    }
                }
            };
            self.line(y, line);
        }
        if pending {
            self.line(end, "Confirm on desktop…".bold());
            return;
        }
        let mut x = 0;
        let n = review.files.len();
        if n == 0 {
            self.line(1, "No staged edits");
        } else {
            let label = if n > 1 {
                format!("Install all {n}")
            } else {
                "Install".into()
            };
            x = self.button(
                footer,
                0,
                decision("A", &label, w < 45).style(accent_style()).bold(),
                Action::Install,
            );
        }
        if request {
            self.button(footer, x, decision("D", "Deny", w < 45), Action::Deny);
        }
        let x = self.button(
            end,
            0,
            shortcut("Esc", if request { "Later" } else { "Back" }),
            Action::Back,
        );
        if n > 1 {
            self.button(end, x, shortcut("Tab", "Next file"), Action::Next);
        }
    }

    fn actions(&mut self, y: u16, draft: &Draft) {
        let request = draft.requesting();
        let n = draft.rows().len();
        let compact = self.inner.width < 49;
        let mut x = 0;
        if !request || n > 0 {
            let blocked = !request && draft.first_issue().is_some();
            let label = if request {
                let grants = draft.grant_count();
                let errors = n - grants;
                if grants == 0 {
                    "Send errors".into()
                } else if errors > 0 && self.inner.width >= 34 {
                    let noun = if errors == 1 { "error" } else { "errors" };
                    let verb = if self.inner.width >= 39 { "send " } else { "" };
                    format!("Approve {grants} + {verb}{errors} {noun}")
                } else {
                    format!("Approve {grants}")
                }
            } else {
                "Apply".into()
            };
            x = self.button(
                y,
                x,
                decision("A", &label, compact)
                    .style(if blocked {
                        secondary_text_style()
                    } else {
                        accent_style()
                    })
                    .bold(),
                Action::Approve,
            );
        } else {
            x = self.button(y, x, shortcut("U", "Undo"), Action::Undo);
        }
        if request {
            x = self.button(y, x, decision("D", "Deny", compact), Action::Deny);
        } else {
            x = self.button(y, x, shortcut("+", "Add"), Action::Add);
        }
        let label = if x + 9 <= self.inner.width {
            shortcut("?", "Details")
        } else {
            Line::from(key_label_spans("?"))
        };
        self.button(y, x, label, Action::Details);
    }
}

fn decision(key: &str, label: &str, compact: bool) -> Line<'static> {
    let mut line = Line::default();
    if !compact {
        line.push_span("[ ");
    }
    line.extend(key_label_spans(key));
    line.push_span(format!(" {label}"));
    if !compact {
        line.push_span(" ]");
    }
    line
}

fn target(row: &Row) -> String {
    let path = row.path().display().to_string();
    if row.tree() && !path.ends_with('/') {
        format!("{path}/")
    } else {
        path
    }
}

fn hints(width: u16, entries: &[(&str, &str)]) -> Vec<Line<'static>> {
    let labels = entries.iter().map(|(k, v)| shortcut(k, v));
    wrap_hint_rows(labels, width, 2, Line::width)
        .into_iter()
        .map(|row| {
            let mut line = Line::default();
            for label in row {
                if !line.spans.is_empty() {
                    line.push_span("  ");
                }
                line.extend(label.spans);
            }
            line
        })
        .collect()
}

fn wrapped(text: &str, width: u16) -> Vec<String> {
    let options = textwrap::Options::new(usize::from(width.max(1)))
        .word_splitter(textwrap::WordSplitter::NoHyphenation);
    textwrap::wrap(text, options)
        .into_iter()
        .map(std::borrow::Cow::into_owned)
        .collect()
}

impl Editor {
    fn hints(&self, width: u16, request: bool) -> Vec<Line<'static>> {
        match self.page {
            Page::List => {
                let mut keys = vec![("↑↓", "Move"), ("Enter", "Path"), ("Space", "r/rw")];
                if let Some(row) = self
                    .draft
                    .as_ref()
                    .and_then(|d| d.rows().get(self.selected))
                {
                    if row.tree() || !row.resolved() {
                        keys.push(("L", "List"));
                    }
                    if row.can_create() {
                        keys.push(("N", "New root file"));
                    }
                    keys.push(("R", if row.admin { "User" } else { "Root" }));
                }
                keys.extend([
                    ("Del", "Remove"),
                    ("U", "Undo"),
                    ("Esc", if request { "Later" } else { "Cancel" }),
                ]);
                hints(width, &keys)
            }
            Page::Note => hints(width, &[("Enter", "Done"), ("Esc", "Back")]),
            _ => Vec::new(),
        }
    }

    fn context(&self, width: u16, draft: &Draft) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let row = draft.rows().get(self.selected);
        let issue = draft.notice(self.selected);
        if let Some(row) = row {
            if Line::from(target(row)).width()
                > usize::from(
                    width
                        .saturating_sub(if issue.is_some() { 12 } else { 10 })
                        .saturating_sub(if row.admin { 6 } else { 0 }),
                )
            {
                let full = wrapped(&target(row), width);
                if full.len() <= 3 {
                    lines.extend(full.into_iter().map(Line::from));
                } else {
                    lines.push(shortcut("?", "Full path"));
                }
            }
            if let Some(old) = draft.previous(row) {
                lines.push(Line::from(format!("Currently {old}")).style(secondary_text_style()));
            }
            if row.access == codex_host_access::Access::List {
                lines.push(Line::from("Names and types only").style(secondary_text_style()));
            } else if row.admin && row.access != codex_host_access::Access::Read {
                lines.push(
                    Line::from("Working copy · review before install")
                        .style(secondary_text_style()),
                );
            }
            if row.named() {
                lines.push(
                    Line::from("Reselect to share the full path.").style(secondary_text_style()),
                );
            }
            let cuts = row.exclusion_count();
            if cuts > 0 {
                lines.push(
                    Line::from(format!("Excluded: {cuts}  ·  ? Details"))
                        .style(secondary_text_style()),
                );
            }
        }
        if draft.discards_edits() {
            lines.push(
                Line::from("Apply discards edits to removed copies.")
                    .style(status_style(StatusTone::Attention)),
            );
        }
        if let Some(path) = draft.retained() {
            lines.push(
                Line::from(format!("{} stays shared.", path.display()))
                    .style(secondary_text_style()),
            );
        }
        let issue = issue.or_else(|| {
            if draft.requesting() {
                (width < 34 && draft.first_issue().is_some())
                    .then(|| "! Errors go to agent".to_owned())
            } else {
                draft
                    .first_issue()
                    .map(|_| "Edit or remove rows marked !".to_owned())
            }
        });
        if let Some(error) = self.error.as_ref().or(issue.as_ref()) {
            lines.extend(
                wrapped(error, width)
                    .into_iter()
                    .map(|s| Line::from(s).style(status_style(StatusTone::Attention))),
            );
        }
        lines
    }

    fn list(&self, canvas: &mut Canvas<'_>, draft: &Draft) {
        let w = canvas.inner.width;
        let h = canvas.inner.height;
        let request = draft.requesting();
        let rows = draft.rows();
        let editing = matches!(self.page, Page::Note);
        let title = if request {
            "New Files Request"
        } else {
            "File Access"
        };
        canvas.line(0, title.bold());
        let mut start = 1;
        if let Some(reason) = rows.get(self.selected).and_then(|r| r.suggestion()) {
            canvas.line(1, reason.reason.clone());
            start += 1;
        }
        let hints = self.hints(w, request);
        let mut end = h;
        let reserve = start + 2 + u16::from(request);
        let hint_count = hints.len().min(h.saturating_sub(reserve) as usize);
        end -= cells(hint_count);
        for (i, hint) in hints.into_iter().take(hint_count).enumerate() {
            canvas.line(end + cells(i), hint);
        }
        end -= 1;
        if self.pending.is_some() {
            let msg = if self
                .pending
                .as_ref()
                .is_some_and(|job| job.kind == super::WorkKind::Commit)
                && rows.iter().any(|r| r.admin)
            {
                "Confirm on desktop…"
            } else {
                "Checking files…"
            };
            canvas.line(end, msg.bold());
        } else {
            canvas.actions(end, draft);
        }
        if !request && draft.changes().next().is_some() && end > start + 1 {
            end -= 1;
            canvas.button(end, 0, shortcut("I", "Review root changes"), Action::Review);
        }
        let info = self.context(w, draft);
        let spare = end.saturating_sub(
            start + cells(rows.len().clamp(1, 8)) + u16::from(request) + cells(info.len()),
        );
        if request {
            end -= 1 + u16::from(spare > 0);
            canvas.note(end, &self.note, editing);
        }
        if spare > 1 {
            start += 1;
        }
        if spare > 2 {
            end -= 1;
        }
        let info_len = info.len().min(usize::from(end.saturating_sub(start + 1)));
        end -= cells(info_len);
        for (i, line) in info.into_iter().rev().take(info_len).enumerate() {
            canvas.line(end + cells(info_len) - cells(i) - 1, line);
        }
        if rows.is_empty() {
            canvas.line(
                start,
                if request {
                    "No files selected"
                } else {
                    "No shared files"
                },
            );
        }
        let window = canvas.window(start, end, rows.len(), self.selected);
        for (y, i) in (start..end).zip(window) {
            let flagged = if request {
                draft.issue(i)
            } else {
                draft.notice(i)
            };
            canvas.row(y, i, &rows[i], i == self.selected, flagged.is_some());
        }
    }

    fn draw(&self, canvas: &mut Canvas<'_>, draft: &Draft) {
        let w = canvas.inner.width;
        let h = canvas.inner.height;
        match &self.page {
            Page::List | Page::Note => self.list(canvas, draft),
            Page::Review(review) => canvas.review(
                review,
                draft.installing(),
                self.pending.is_some(),
                self.error.as_deref(),
            ),
            Page::Path(location) => {
                canvas.line(0, "Desktop path".bold());
                canvas.input(2, 0, &location.input);
                if let Some(error) = &self.error {
                    for (y, line) in (3..h - 1).zip(wrapped(error, w)) {
                        canvas.line(
                            y,
                            Line::from(line).style(status_style(StatusTone::Attention)),
                        );
                    }
                }
                let x = canvas.button(h - 1, 0, shortcut("Enter", "Use"), Action::Accept);
                let x = canvas.button(h - 1, x, shortcut("Tab", "Browse"), Action::Browse);
                canvas.button(h - 1, x, shortcut("Esc", "Back"), Action::Back);
            }
            Page::Browse(_, picker) => {
                canvas.line(0, "Choose file or folder".bold());
                canvas.line(
                    1,
                    center_truncate_path(
                        &picker
                            .item(picker.index)
                            .map_or(&picker.dir, |item| &item.path)
                            .display()
                            .to_string(),
                        w.into(),
                    ),
                );
                let mut end = h - 1;
                let x = canvas.button(
                    end,
                    0,
                    shortcut("Enter", "Choose"),
                    Action::Pick(picker.index),
                );
                let x = canvas.button(end, x, shortcut("Esc", "Back"), Action::Back);
                if let Some(item) = picker.item(picker.index) {
                    let right = item.kind != super::picker::Kind::Open || item.depth == 0;
                    canvas.button(
                        end,
                        x,
                        shortcut("← →", "Fold/open"),
                        Action::Navigate(picker.index, right),
                    );
                }
                canvas.line(2, Line::from("Filter").style(secondary_text_style()));
                canvas.input(2, 8, &picker.filter);
                if let Some(error) = &self.error {
                    end -= 1;
                    canvas.line(
                        end,
                        Line::from(error.clone()).style(status_style(StatusTone::Attention)),
                    );
                }
                let window = canvas.window(3, end, picker.visible.len(), picker.index);
                if picker.visible.is_empty() && end > 3 {
                    canvas.line(3, "No matches");
                }
                for (y, i) in (3..end).zip(window) {
                    let Some(item) = picker.item(i) else { continue };
                    let prefix = if picker.index == i { "› " } else { "  " };
                    let indent = item.depth.saturating_mul(2).min(usize::from(w / 3));
                    let label = center_truncate_path(
                        &item.label,
                        usize::from(w).saturating_sub(4 + indent),
                    );
                    canvas.line(
                        y,
                        format!("{prefix}{}{}{label}", " ".repeat(indent), item.marker()),
                    );
                    if item.depth > 0
                        && matches!(
                            item.kind,
                            super::picker::Kind::Open | super::picker::Kind::Folder
                        )
                    {
                        let hit = canvas.rect(y, cells(indent + 2), 2);
                        canvas.hits.targets.push((
                            hit,
                            Action::Navigate(i, item.kind == super::picker::Kind::Folder),
                        ));
                    }
                    let rect = canvas.rect(y, 0, w);
                    if picker.index == i {
                        canvas.buf.set_style(rect, selection_style());
                    }
                    canvas.hits.targets.push((rect, Action::Pick(i)));
                }
            }
            Page::Details { lines, offset } => {
                canvas.line(0, "File Access".bold());
                let body: Vec<_> = lines.iter().flat_map(|line| wrapped(line, w)).collect();
                let size = usize::from(h - 2);
                let max = body.len().saturating_sub(size);
                canvas.hits.max_scroll = max;
                canvas.hits.page = i16::try_from(size).unwrap_or(i16::MAX);
                for (y, line) in (1..h - 1).zip(body.into_iter().skip((*offset).min(max))) {
                    canvas.line(y, line);
                }
                let x = canvas.button(h - 1, 0, shortcut("Esc", "Back"), Action::Back);
                if self.family.running() > 0 {
                    canvas.button(h - 1, x, shortcut("S", "Stop commands"), Action::Stop);
                }
            }
        }
    }
}

impl Renderable for Editor {
    fn desired_height(&self, width: u16) -> u16 {
        let w = width.saturating_sub(4);
        let Some(draft) = &self.draft else { return 7 };
        let height = match &self.page {
            Page::List | Page::Note => {
                let n = draft.rows().len().clamp(1, 8);
                let controls =
                    self.hints(w, draft.requesting()).len() + self.context(w, draft).len();
                n + controls + if draft.requesting() { 7 } else { 4 }
            }
            Page::Path(_) => 6 + self.error.as_ref().map_or(0, |e| wrapped(e, w).len()),
            Page::Browse(_, picker) => picker.items_len().clamp(3, 9) + 5,
            Page::Review(_) => 19,
            Page::Details { .. } => 12,
        };
        cells(height.min(20) + 2)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(accent_style());
        block.render(area, buf);
        let inner = Rect::new(
            area.x + 2,
            area.y + 1,
            area.width.saturating_sub(4),
            area.height.saturating_sub(2),
        );
        let mut canvas = Canvas {
            inner,
            buf,
            hits: Painted::default(),
        };
        if inner.width < 24 || inner.height < 5 {
            if !inner.is_empty() {
                canvas.line(0, "Enlarge to review");
            }
        } else if let Some(draft) = &self.draft {
            self.draw(&mut canvas, draft);
        } else {
            canvas.line(
                0,
                self.error
                    .clone()
                    .unwrap_or_else(|| "Checking files…".into()),
            );
        }
        self.painted.replace(canvas.hits);
    }

    fn cursor_pos(&self, _area: Rect) -> Option<(u16, u16)> {
        self.painted.borrow().cursor
    }
}
