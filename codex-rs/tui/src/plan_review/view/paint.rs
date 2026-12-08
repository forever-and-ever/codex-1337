//! Review layout maps displayed graphemes back to the immutable Markdown source.
mod marks;
mod projection;
mod text;

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use crossterm::terminal::window_size;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;

use self::marks::Marks;
use self::marks::Palette;
use self::marks::intersects;
use self::projection::Projection;
use self::text::Layout;
use self::text::Text;
use crate::plan_review::ReviewNote;
use crate::warpaint::Figure;
use crate::warpaint::Ground;

#[derive(Debug)]
pub(super) struct Document {
    text: Text,
    pub(super) presentation: Presentation,
    source: Arc<Layout>,
    scroll: Option<Scroll>,
    area: Rect,
    aspect: Aspect,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Presentation {
    Rendered,
    Source,
}

impl Presentation {
    pub(super) fn switch_hint(self) -> &'static str {
        match self {
            Self::Rendered => "v: show source",
            Self::Source => "v: show rendered",
        }
    }
}

pub(super) struct PaintState<'a> {
    pub(super) notes: &'a [ReviewNote],
    pub(super) source_top: usize,
    pub(super) selection: Option<Range<usize>>,
    pub(super) active: Option<u64>,
    pub(super) ledger_top: usize,
}

#[derive(Debug, Default)]
pub(super) struct Geometry {
    pub(super) source: Rect,
    pub(super) ledger: Rect,
    pub(super) source_rows: usize,
    pub(super) ledger_rows: usize,
    pub(super) source_top: usize,
    pub(super) ledger_top: usize,
    layout: Arc<Layout>,
    note_rows: Vec<u64>,
    painted_notes: Vec<(u16, u64)>,
    visible: Vec<VisibleRow>,
}

#[derive(Debug, Default)]
struct VisibleRow {
    numbers: Vec<(Range<u16>, u64)>,
}

impl Geometry {
    pub(super) fn source_hit(&self, x: u16, y: u16) -> Option<Range<usize>> {
        if !self.source.contains(Position::new(x, y)) {
            return None;
        }
        let col = x - self.source.x;
        let row = usize::from(y - self.source.y) + self.source_top;
        let positions = &self.layout.positions[self.layout.rows.get(row)?.glyphs.clone()];
        let index = positions.partition_point(|position| position.cells.end <= col);
        let position = positions.get(index)?;
        position
            .cells
            .contains(&col)
            .then(|| position.bytes.clone())
    }

    pub(super) fn source_row(&self, offset: usize) -> Option<usize> {
        self.layout.row_for(offset)
    }

    pub(super) fn source_position(&self, offset: usize) -> Option<(usize, u16)> {
        self.layout.position_for(offset)
    }

    pub(super) fn source_offset(&self, row: usize, col: u16) -> Option<usize> {
        self.layout.offset_for(row, col)
    }

    pub(super) fn source_cursor(&self, offset: usize) -> Option<(u16, u16)> {
        let (row, col) = self.source_position(offset)?;
        let y = u16::try_from(row.checked_sub(self.source_top)?).ok()?;
        (y < self.source.height).then(|| {
            let x = col.min(self.layout.width.saturating_sub(1));
            (self.source.x + x, self.source.y + y)
        })
    }

    pub(super) fn note_hit(&self, x: u16, y: u16) -> Option<u64> {
        let point = Position::new(x, y);
        if self.ledger.contains(point) {
            return self
                .painted_notes
                .iter()
                .find_map(|&(row, id)| (row == y).then_some(id));
        }
        if !self.source.contains(point) {
            return None;
        }
        self.visible
            .get(usize::from(y - self.source.y))?
            .numbers
            .iter()
            .find_map(|(columns, id)| columns.contains(&x).then_some(*id))
    }

    pub(super) fn note_row(&self, id: u64) -> Option<usize> {
        self.note_rows.iter().position(|&note| note == id)
    }
}

impl Document {
    pub(super) fn new(source: &str) -> Self {
        Self {
            text: Text::new(source.len(), Projection::markdown(source)),
            presentation: Presentation::Rendered,
            source: Arc::default(),
            scroll: None,
            area: Rect::ZERO,
            aspect: Aspect::default(),
        }
    }

    pub(super) fn adjacent(&self, offset: usize, forward: bool) -> Option<Range<usize>> {
        self.text.adjacent(offset, forward)
    }

    pub(super) fn visible_selection(&self, range: Range<usize>) -> Option<Range<usize>> {
        self.text.visible_selection(range)
    }

    pub(super) fn quote<'a>(&'a self, range: Range<usize>, source_quote: &'a str) -> &'a str {
        self.text.quote(range).unwrap_or(source_quote)
    }

    pub(super) fn toggle_presentation(&mut self, markdown: &str, top: usize) -> usize {
        let anchor = self.source.rows.get(top).map_or(0, |row| row.start);
        let (next, projection) = match self.presentation {
            Presentation::Source => (Presentation::Rendered, Projection::markdown(markdown)),
            Presentation::Rendered => (Presentation::Source, Projection::literal(markdown)),
        };
        self.presentation = next;
        self.text = Text::new(markdown.len(), projection);
        self.source = Arc::new(self.text.wrap(self.source.width));
        self.source.row_for(anchor).unwrap_or_default()
    }

    pub(super) fn paint(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        state: PaintState<'_>,
    ) -> Geometry {
        let area = area.intersection(buf.area);
        if area.is_empty() {
            return Geometry::default();
        }
        if self.area != area {
            self.area = area;
            self.aspect = Aspect::detect();
        }
        let panes = Panes::split(area, self.aspect);
        let width = panes.source.width - gutter_width(panes.source.width);
        let source_top = if self.source.width == width {
            state.source_top
        } else {
            let reflow = self.text.wrap(width);
            let top = self
                .source
                .rows
                .get(state.source_top)
                .and_then(|row| reflow.row_for(row.start))
                .unwrap_or_default();
            self.source = Arc::new(reflow);
            top
        };
        let source_rows = self.source.rows.len();
        let source_top = scroll_top(source_top, source_rows, panes.source.height);
        let mut notes = state
            .notes
            .iter()
            .map(|note| {
                (
                    self.source.row_for(note.range.start).unwrap_or_default(),
                    note,
                )
            })
            .collect::<Vec<_>>();
        let rail = panes.rail();
        if rail {
            notes.sort_unstable_by_key(|&(row, note)| (row, note.range.start, note.id));
        }

        // A rail follows source scrolling until the user scrolls the notes or selects one.
        let follows_source =
            rail && state.active.is_none()
                && self.scroll.as_ref().is_none_or(|last| {
                    last.source != source_top && last.ledger == state.ledger_top
                });
        let ledger_top = if follows_source {
            notes.partition_point(|&(row, _)| row < source_top)
        } else {
            state.ledger_top
        };
        let ledger_rows = notes.len();
        let ledger_top = scroll_top(ledger_top, ledger_rows, panes.ledger.height);
        self.scroll = Some(Scroll {
            source: source_top,
            ledger: ledger_top,
        });

        let mut geometry = Geometry {
            source: panes.source,
            ledger: panes.ledger,
            source_rows,
            ledger_rows,
            source_top,
            ledger_top,
            layout: Arc::clone(&self.source),
            note_rows: notes.iter().map(|(_, note)| note.id).collect(),
            painted_notes: Vec::new(),
            visible: Vec::new(),
        };
        let palette = Palette::new();
        Clear.render(area, buf);
        buf.set_style(panes.source, Style::default().bg(Ground::Dais.color()));
        panes.draw_divider(buf);
        draw_ledger(buf, &mut geometry, &notes, rail, state.active, &palette);
        self.draw_source(buf, &mut geometry, state, &palette);
        geometry
    }

    fn draw_source(
        &self,
        buf: &mut Buffer,
        geometry: &mut Geometry,
        state: PaintState<'_>,
        palette: &Palette,
    ) {
        let PaintState {
            notes,
            selection,
            active,
            ..
        } = state;
        let mut marks = Marks::new(notes, palette);
        let active_tint = active.map(|id| palette.tint(&[id]));
        let ground = Style::default().bg(Ground::Dais.color());
        for (y, row) in (geometry.source.y..geometry.source.bottom())
            .zip(self.source.rows.iter().skip(geometry.source_top))
        {
            let mut numbers = BTreeSet::new();
            let mut first = true;
            for i in row.glyphs.clone() {
                let glyph = &self.text.glyphs[i];
                let position = &self.source.positions[i];
                if marks.visit(&glyph.bytes) || first {
                    numbers.extend(marks.ids.iter().copied());
                    first = false;
                }
                let mut style = ground.patch(glyph.style).patch(marks.style);
                if let Some(tint) = active_tint
                    && active.is_some_and(|id| marks.ids.binary_search(&id).is_ok())
                {
                    style = style.patch(tint).underlined().bold();
                    if marks.ids.len() > 1
                        && let Some(blend) = marks.style.bg
                    {
                        style = style.underline_color(blend);
                    }
                }
                if selection
                    .as_ref()
                    .is_some_and(|selection| intersects(&glyph.bytes, selection))
                {
                    style = style.reversed();
                }
                self.text
                    .draw_glyph(glyph, position, buf, geometry.source.x, y, style);
            }
            let gutter = geometry.source.x + self.source.width;
            geometry.visible.push(draw_numbers(
                buf,
                y,
                gutter..geometry.source.right(),
                numbers,
                palette,
            ));
        }
    }
}

fn draw_numbers(
    buf: &mut Buffer,
    y: u16,
    columns: Range<u16>,
    ids: BTreeSet<u64>,
    palette: &Palette,
) -> VisibleRow {
    let mut row = VisibleRow::default();
    let mut x = columns.start.saturating_add(1);
    let mut remaining = ids.len();
    for id in ids {
        remaining -= 1;
        let label = id.to_string();
        let available = usize::from(columns.end.saturating_sub(x));
        if label.len() + usize::from(remaining > 0) > available {
            if available > 0 {
                buf.set_stringn(x, y, "+", /* max_width */ 1, Figure::InkMuted.color());
                row.numbers.push((x..x + 1, id));
            }
            break;
        }
        let (end, _) = buf.set_stringn(x, y, &label, available, palette.tint(&[id]));
        row.numbers.push((x..end, id));
        x = end.saturating_add(1);
    }
    row
}

fn gutter_width(width: u16) -> u16 {
    match width {
        0..=15 => 0,
        16..=43 => 5,
        _ => 12,
    }
}

#[derive(Debug)]
struct Scroll {
    source: usize,
    ledger: usize,
}

fn scroll_top(requested: usize, rows: usize, height: u16) -> usize {
    requested.min(rows.saturating_sub(usize::from(height.max(1))))
}

#[derive(Clone, Copy, Debug)]
struct Aspect {
    width: u64,
    height: u64,
}

impl Default for Aspect {
    fn default() -> Self {
        Self {
            width: 1,
            height: 2,
        }
    }
}

impl Aspect {
    fn detect() -> Self {
        let Ok(size) = window_size() else {
            return Self::default();
        };
        let width = u64::from(size.width) * u64::from(size.rows);
        let height = u64::from(size.height) * u64::from(size.columns);
        if width == 0 || height == 0 {
            Self::default()
        } else {
            Self { width, height }
        }
    }

    fn favors_rail(self, area: Rect) -> bool {
        area.width >= 3
            && u64::from(area.width) * self.width * 4 >= u64::from(area.height) * self.height * 5
    }
}

struct Panes {
    source: Rect,
    ledger: Rect,
    divider: Rect,
}

impl Panes {
    fn split(area: Rect, aspect: Aspect) -> Self {
        if aspect.favors_rail(area) {
            let width = (area.width / 3).clamp(1, 44);
            let source = Rect::new(area.x, area.y, area.width - width - 1, area.height);
            let divider = Rect::new(source.right(), area.y, 1, area.height);
            let ledger = Rect::new(divider.right(), area.y, width, area.height);
            Self {
                source,
                ledger,
                divider,
            }
        } else if area.height >= 2 {
            let height = (area.height / 3).clamp(1, 8);
            let rule = u16::from(area.height >= 3);
            let source = Rect::new(area.x, area.y, area.width, area.height - height - rule);
            let divider = Rect::new(area.x, source.bottom(), area.width, rule);
            let ledger = Rect::new(area.x, divider.bottom(), area.width, height);
            Self {
                source,
                ledger,
                divider,
            }
        } else {
            Self {
                source: area,
                ledger: Rect::ZERO,
                divider: Rect::ZERO,
            }
        }
    }

    fn rail(&self) -> bool {
        self.ledger.x > self.source.x
    }

    fn draw_divider(&self, buf: &mut Buffer) {
        let rect = self.divider;
        let style = Style::default().fg(Figure::Rule.color());
        let symbol = if self.rail() { "│" } else { "─" };
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                buf[(x, y)].set_symbol(symbol).set_style(style);
            }
        }
    }
}

fn draw_ledger(
    buf: &mut Buffer,
    geometry: &mut Geometry,
    notes: &[(usize, &ReviewNote)],
    rail: bool,
    active: Option<u64>,
    palette: &Palette,
) {
    let area = geometry.ledger;
    let top = geometry.ledger_top;
    let height = usize::from(area.height);
    let count = (notes.len() - top).min(height);
    let mut next = 0;
    for (index, &(anchor, note)) in notes[top..top + count].iter().enumerate() {
        // Keep each note beside its anchor, reserving room for unpainted neighbors.
        let preferred = if rail {
            anchor.saturating_sub(geometry.source_top)
        } else {
            index
        };
        let row = preferred.clamp(next, height - (count - index));
        next = row + 1;
        let Ok(row) = u16::try_from(row) else {
            continue;
        };
        let y = area.y + row;
        geometry.painted_notes.push((y, note.id));

        let active = active == Some(note.id);
        let style = if active {
            Style::default()
                .fg(Figure::InkSelected.color())
                .bg(Ground::Selection.color())
        } else {
            Style::default()
        };
        buf.set_style(Rect::new(area.x, y, area.width, 1), style);
        let label = format!("{} ", note.id);
        let width = label_width(&label, area.width);
        let tint = palette.tint(&[note.id]);
        let tint = if active {
            tint.bold().underlined()
        } else {
            tint
        };
        buf.set_stringn(area.x, y, label, usize::from(width), tint);
        let preview = note.text.trim_start().lines().next().unwrap_or_default();
        buf.set_stringn(
            area.x + width,
            y,
            preview,
            usize::from(area.width - width),
            style,
        );
    }
}

fn label_width(label: &str, width: u16) -> u16 {
    u16::try_from(label.len())
        .unwrap_or(u16::MAX)
        .min(width.saturating_sub(1))
}

#[cfg(test)]
mod tests;
