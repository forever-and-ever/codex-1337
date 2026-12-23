//! Passive shortcut hints arranged in responsive columns for composer menus and floating key chord guides.

use super::selection_popup_common::menu_surface_inset;
use super::selection_popup_common::menu_surface_padding_height;
use super::selection_popup_common::render_menu_surface;
use crate::line_truncation::line_width;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::Insets;
use crate::render::RectExt as _;
use crate::render::renderable::Renderable;
use crate::style::accent_color;
use crate::style::secondary_text_style;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Styled;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Block;
use ratatui::widgets::Clear;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

const COLUMN_GAP: usize = 2;
const MIN_COLUMN_WIDTH: usize = 32;
const COMMAND_SEPARATOR: &str = "   ";
const SINGLE_COLUMN_ENTRY_LIMIT: usize = 5;

pub(crate) struct ShortcutHud {
    title: String,
    pub(crate) viewport: Option<Rect>,
    entries: HudEntries,
    commands: Vec<Line<'static>>,
}

enum HudEntries {
    Dialog {
        entries: Vec<Line<'static>>,
        page: isize,
    },
    Flat(Vec<Line<'static>>),
    Grouped(Vec<(&'static str, Vec<Line<'static>>)>),
}

impl ShortcutHud {
    pub(crate) fn dialog(
        title: impl Into<String>,
        entries: Vec<Line<'static>>,
        page: isize,
        commands: Vec<Line<'static>>,
    ) -> Self {
        Self {
            title: title.into(),
            viewport: None,
            entries: HudEntries::Dialog { entries, page },
            commands,
        }
    }

    fn render_dialog(
        &self,
        entries: &[Line<'static>],
        page: isize,
        viewport: Rect,
        buf: &mut Buffer,
    ) -> Rect {
        let title = Line::from(format!(" {} ", self.title)).bold();
        let content_width = entries
            .iter()
            .map(line_width)
            .max()
            .unwrap_or_default()
            .max(line_width(&title))
            .max(
                self.commands.iter().map(line_width).sum::<usize>()
                    + self.commands.len().saturating_sub(1) * COMMAND_SEPARATOR.len(),
            );
        let width = u16::try_from(content_width.saturating_add(6))
            .unwrap_or(u16::MAX)
            .min(viewport.width);
        let commands = self.command_lines(width.saturating_sub(6));
        let rows = entries.len() + commands.len() + usize::from(!entries.is_empty());
        let height = u16::try_from(rows + 4)
            .unwrap_or(u16::MAX)
            .min(viewport.height);
        let area = Rect::new(
            viewport.x + (viewport.width - width) / 2,
            viewport.y + (viewport.height - height) / 2,
            width,
            height,
        );
        Clear.render(area, buf);
        let padding = 1 + u16::from(usize::from(height) >= rows + 4);
        let content = area.inset(Insets::tlbr(padding, 3, padding, 3));
        let commands = if commands.len() + 1 < usize::from(content.height) {
            commands
        } else {
            Vec::new()
        };
        let footer = commands.len() + usize::from(!commands.is_empty());
        let capacity = usize::from(content.height).saturating_sub(footer).max(1);
        let pages = isize::try_from(entries.len().div_ceil(capacity))
            .unwrap_or(isize::MAX)
            .max(1);
        let index = page.rem_euclid(pages).unsigned_abs();
        let mut block = Block::bordered()
            .style(crate::style::shortcut_hud_style())
            .border_style(secondary_text_style())
            .title(title.centered());
        if pages > 1 {
            let position = format!(" ↑ {}/{pages} ↓ ", index + 1);
            block = block.title_bottom(Line::from(position).centered());
        }
        block.render(area, buf);
        let entries = entries
            .iter()
            .skip(index * capacity)
            .take(capacity)
            .cloned()
            .map(|entry| truncate_line_with_ellipsis_if_overflow(entry, usize::from(content.width)))
            .collect();
        Self::render_lines(entries, commands, content, buf);
        area
    }

    pub(crate) fn new(
        title: impl Into<String>,
        entries: Vec<Line<'static>>,
        commands: Vec<Line<'static>>,
    ) -> Self {
        Self {
            title: title.into(),
            viewport: None,
            entries: HudEntries::Flat(entries),
            commands,
        }
    }

    pub(crate) fn leader(title: String, groups: Vec<(&'static str, Vec<Line<'static>>)>) -> Self {
        Self {
            title,
            viewport: None,
            entries: HudEntries::Grouped(groups),
            commands: vec!["Esc cancel".dim().into()],
        }
    }

    pub(crate) fn item(key: impl Into<String>, label: Span<'static>) -> Line<'static> {
        vec![
            key.into().fg(accent_color()),
            " · ".set_style(secondary_text_style()),
            label,
        ]
        .into()
    }

    fn body_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![Line::default()];
        lines.extend(match &self.entries {
            HudEntries::Dialog { entries, .. } => entries.clone(),
            HudEntries::Flat(entries) => {
                let limit = if entries.len() > SINGLE_COLUMN_ENTRY_LIMIT {
                    2
                } else {
                    1
                };
                grid_lines(entries, width, limit)
            }
            HudEntries::Grouped(groups) => grouped_lines(groups, width),
        });
        lines
    }

    fn command_lines(&self, width: u16) -> Vec<Line<'static>> {
        crate::footer_hint::wrap_hint_rows(
            self.commands.iter().cloned(),
            width,
            COMMAND_SEPARATOR.len(),
            Line::width,
        )
        .into_iter()
        .map(|row| {
            let mut spans = Vec::new();
            for (index, command) in row.into_iter().enumerate() {
                if index > 0 {
                    spans.push(COMMAND_SEPARATOR.into());
                }
                spans.extend(command.spans);
            }
            spans.into()
        })
        .collect()
    }

    pub(crate) fn paint(&self, frame: &mut crate::custom_terminal::Frame) -> Rect {
        let viewport = self
            .viewport
            .map_or(frame.area(), |area| area.intersection(frame.area()));
        let area = self.render_overlay(viewport, frame.buffer);
        if frame
            .cursor_position
            .is_some_and(|cursor| area.contains(cursor))
        {
            frame.cursor_position = None;
        }
        area
    }

    fn render_overlay(&self, viewport: Rect, buf: &mut Buffer) -> Rect {
        if let HudEntries::Dialog { entries, page } = &self.entries {
            return self.render_dialog(entries, *page, viewport, buf);
        }
        // Inline composers can allocate just a few rows. Put caller commands in the title
        // when they fit; otherwise reserve rows for them below the completions.
        if viewport.height < 7
            && let HudEntries::Flat(entries) = &self.entries
        {
            Clear.render(viewport, buf);
            buf.set_style(viewport, crate::style::shortcut_hud_style());
            let mut title = Line::from(self.title.as_str().bold());
            let mut commands = self.command_lines(viewport.width);
            if commands.len() == 1
                && title.width() + COMMAND_SEPARATOR.len() + commands[0].width()
                    <= usize::from(viewport.width)
            {
                title.spans.push(COMMAND_SEPARATOR.into());
                title.spans.extend(commands.remove(/*index*/ 0).spans);
            }
            title.render(viewport, buf);
            let body = viewport.inset(Insets::tlbr(
                /*top*/ 1, /*left*/ 0, /*bottom*/ 0, /*right*/ 0,
            ));
            let lines = grid_lines(entries, body.width, /*max_columns*/ 2);
            if commands.is_empty() {
                render_clipped(lines, body, buf);
            } else {
                Self::render_lines(lines, commands, body, buf);
            }
            return viewport;
        }
        let bounds = viewport.inset(Insets::tlbr(
            /*top*/ 0, /*left*/ 0, /*bottom*/ 1, /*right*/ 2,
        ));
        let width = viewport.width.div_ceil(2).max(32).min(bounds.width);
        let inner_width = width.saturating_sub(4);
        let body = self.body_lines(inner_width);
        let commands = self.command_lines(inner_width);
        // Reserve a row for the title and a gap above the commands.
        let height = u16::try_from(body.len() + 2 + commands.len())
            .unwrap_or(u16::MAX)
            .min(bounds.height);
        let area = Rect::new(
            bounds.right() - width,
            bounds.bottom() - height,
            width,
            height,
        );
        Clear.render(area, buf);
        buf.set_style(area, crate::style::shortcut_hud_style());
        Line::from(vec![
            "─ ".dim(),
            self.title.as_str().bold(),
            " ".into(),
            "─".repeat(usize::from(width)).dim(),
        ])
        .render(area, buf);
        Self::render_lines(
            body,
            commands,
            area.inset(Insets::tlbr(
                /*top*/ 1, /*left*/ 2, /*bottom*/ 0, /*right*/ 2,
            )),
            buf,
        );
        area
    }

    fn render_lines(
        lines: Vec<Line<'static>>,
        commands: Vec<Line<'static>>,
        content: Rect,
        buf: &mut Buffer,
    ) {
        let command_height = u16::try_from(commands.len())
            .unwrap_or(u16::MAX)
            .min(content.height);
        let gap = u16::from(command_height > 0 && command_height < content.height);
        let body = Rect {
            height: content.height.saturating_sub(command_height + gap),
            ..content
        };
        let command_area = Rect {
            y: content.bottom().saturating_sub(command_height),
            height: command_height,
            ..content
        };
        render_clipped(lines, body, buf);
        Paragraph::new(commands).render(command_area, buf);
    }
}

impl Renderable for ShortcutHud {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        let content = render_menu_surface(area, buf);
        let commands = self.command_lines(content.width);
        let mut lines = self.body_lines(content.width);
        lines.insert(0, self.title.clone().bold().into());
        Self::render_lines(lines, commands, content, buf);
    }

    fn desired_height(&self, width: u16) -> u16 {
        let content_width = menu_surface_inset(Rect::new(
            /*x*/ 0,
            /*y*/ 0,
            width,
            /*height*/ u16::MAX,
        ))
        .width;
        let body_height = 1 + self.body_lines(content_width).len();
        let command_height = self.command_lines(content_width).len();
        u16::try_from(body_height + 1 + command_height)
            .unwrap_or(u16::MAX)
            .saturating_add(menu_surface_padding_height())
    }
}

fn grouped_lines(groups: &[(&'static str, Vec<Line<'static>>)], width: u16) -> Vec<Line<'static>> {
    let count = column_count(width, groups.len());
    let groups_per_column = groups.len().div_ceil(count).max(1);
    let mut columns = vec![Vec::new(); count];
    for (index, (title, entries)) in groups.iter().enumerate() {
        let column = &mut columns[index / groups_per_column];
        if !column.is_empty() {
            column.push(Line::default());
        }
        column.push((*title).dim().into());
        column.extend(entries.iter().cloned());
    }
    column_lines(&columns, width)
}

fn column_count(width: u16, limit: usize) -> usize {
    ((usize::from(width) + COLUMN_GAP) / (MIN_COLUMN_WIDTH + COLUMN_GAP)).clamp(1, limit.max(1))
}

fn grid_lines(items: &[Line<'static>], width: u16, max_columns: usize) -> Vec<Line<'static>> {
    let count = column_count(width, max_columns.min(items.len()));
    let rows = items.len().div_ceil(count).max(1);
    column_lines(&items.chunks(rows).collect::<Vec<_>>(), width)
}

fn column_lines(columns: &[impl AsRef<[Line<'static>]>], width: u16) -> Vec<Line<'static>> {
    let rows = columns
        .iter()
        .map(|column| column.as_ref().len())
        .max()
        .unwrap_or_default();
    let count = columns.len().max(1);
    let cell_width = usize::from(width).saturating_sub(COLUMN_GAP * (count - 1)) / count;
    (0..rows)
        .map(|row| {
            let mut line = Line::default();
            for (index, column) in columns.iter().enumerate() {
                let item = column.as_ref().get(row).cloned().unwrap_or_default();
                let item = truncate_line_with_ellipsis_if_overflow(item, cell_width);
                let padding = cell_width.saturating_sub(line_width(&item)) + COLUMN_GAP;
                line.extend(item.spans);
                if index + 1 < count {
                    line.push_span(" ".repeat(padding));
                }
            }
            line
        })
        .collect()
}

fn render_clipped(mut lines: Vec<Line<'static>>, area: Rect, buf: &mut Buffer) {
    if area.is_empty() {
        return;
    }
    let height = usize::from(area.height);
    if lines.len() > height {
        lines.truncate(height);
        lines[height - 1] = "… more shortcuts".dim().into();
    }
    Paragraph::new(lines).render(area, buf);
}
