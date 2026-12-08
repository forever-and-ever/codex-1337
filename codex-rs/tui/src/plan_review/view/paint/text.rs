use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

use super::projection::Projection;

#[derive(Debug)]
pub(super) struct Text {
    display: String,
    source_len: usize,
    pub(super) glyphs: Vec<Glyph>,
}

#[derive(Debug)]
pub(super) struct Glyph {
    pub(super) bytes: Range<usize>,
    display: Range<usize>,
    pub(super) style: Style,
    shape: Shape,
    break_after: bool,
}

#[derive(Debug)]
enum Shape {
    LineEnd,
    Tab,
    Literal(u16),
    Replacement,
}

#[derive(Debug, Default)]
pub(super) struct Layout {
    pub(super) width: u16,
    pub(super) rows: Vec<Row>,
    pub(super) positions: Vec<Position>,
    pub(super) bytes: usize,
}

#[derive(Debug)]
pub(super) struct Position {
    pub(super) cells: Range<u16>,
    pub(super) bytes: Range<usize>,
}

#[derive(Debug)]
pub(super) struct Row {
    pub(super) start: usize,
    pub(super) glyphs: Range<usize>,
}

impl Text {
    pub(super) fn new(source_len: usize, projection: Projection) -> Self {
        let Projection { display, runs } = projection;
        let glyphs = {
            let mut breaks = linebreaks(&display).peekable();
            let mut run = 0;
            display
                .grapheme_indices(true)
                .map(|(start, grapheme)| {
                    let end = start + grapheme.len();
                    while runs[run].display.end <= start {
                        run += 1;
                    }
                    let first = &runs[run];
                    while runs[run].display.end < end {
                        run += 1;
                    }
                    while breaks.peek().is_some_and(|&(offset, _)| offset < end) {
                        breaks.next();
                    }
                    let shape = match grapheme {
                        "\n" | "\r\n" | "\r" => Shape::LineEnd,
                        "\t" => Shape::Tab,
                        text if text.contains(char::is_control) => Shape::Replacement,
                        text => match text.cell_width() {
                            0 => Shape::Replacement,
                            width => Shape::Literal(width),
                        },
                    };
                    Glyph {
                        bytes: first.start(start)..runs[run].end(end),
                        display: start..end,
                        style: first.style,
                        shape,
                        break_after: breaks.next_if(|&(offset, _)| offset == end).is_some(),
                    }
                })
                .collect()
        };
        Self {
            display,
            source_len,
            glyphs,
        }
    }

    pub(super) fn wrap(&self, width: u16) -> Layout {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut start = 0;
        while start < self.glyphs.len() {
            let mut end = start;
            let mut column = 0;
            let mut soft_break = None;
            while let Some(glyph) = self.glyphs.get(end) {
                if matches!(glyph.shape, Shape::LineEnd) {
                    end += 1;
                    break;
                }
                let cells = glyph.width(column, width);
                if cells > width - column {
                    end = soft_break.unwrap_or(end);
                    break;
                }
                column += cells;
                end += 1;
                if glyph.break_after {
                    soft_break = Some(end);
                }
            }
            rows.push(Row {
                start: self.glyphs[start].bytes.start,
                glyphs: start..end,
            });
            start = end;
        }
        if self
            .glyphs
            .last()
            .is_none_or(|glyph| matches!(glyph.shape, Shape::LineEnd))
        {
            rows.push(Row {
                start: self.source_len,
                glyphs: start..start,
            });
        }
        let mut positions = Vec::with_capacity(self.glyphs.len());
        for row in &rows {
            let mut column = 0;
            for glyph in &self.glyphs[row.glyphs.clone()] {
                let right = column + glyph.width(column, width).min(width - column);
                positions.push(Position {
                    cells: column..right,
                    bytes: glyph.bytes.clone(),
                });
                column = right;
            }
        }
        Layout {
            width,
            rows,
            positions,
            bytes: self.source_len,
        }
    }

    pub(super) fn adjacent(&self, offset: usize, forward: bool) -> Option<Range<usize>> {
        let glyph = if forward {
            self.glyphs
                .partition_point(|glyph| glyph.bytes.end <= offset)
        } else {
            self.glyphs
                .partition_point(|glyph| glyph.bytes.start < offset)
                .checked_sub(1)?
        };
        Some(self.glyphs.get(glyph)?.bytes.clone())
    }

    pub(super) fn draw_glyph(
        &self,
        glyph: &Glyph,
        position: &Position,
        buf: &mut Buffer,
        x: u16,
        y: u16,
        style: Style,
    ) {
        let cells = position.cells.end - position.cells.start;
        if cells == 0 {
            return;
        }
        let symbol = match glyph.shape {
            Shape::LineEnd | Shape::Tab => " ",
            Shape::Literal(wide) if wide == cells => &self.display[glyph.display.clone()],
            Shape::Literal(_) | Shape::Replacement => "�",
        };
        let start = x + position.cells.start;
        buf[(start, y)].set_symbol(symbol).set_style(style);
        for column in start + 1..x + position.cells.end {
            buf[(column, y)].set_symbol(" ").set_style(style);
        }
    }
}

impl Glyph {
    fn width(&self, column: u16, width: u16) -> u16 {
        match self.shape {
            Shape::Tab => (4 - column % 4).min(width),
            Shape::Literal(cells) if cells <= width => cells,
            Shape::LineEnd | Shape::Literal(_) | Shape::Replacement => 1,
        }
    }
}

impl Text {
    pub(super) fn visible_selection(&self, range: Range<usize>) -> Option<Range<usize>> {
        let hits = self.selected(range);
        Some(hits.first()?.bytes.start..hits.last()?.bytes.end)
    }

    fn selected(&self, range: Range<usize>) -> &[Glyph] {
        let start = self.glyphs.partition_point(|g| g.bytes.end <= range.start);
        let end = self.glyphs.partition_point(|g| g.bytes.start < range.end);
        self.glyphs.get(start..end).unwrap_or_default()
    }

    pub(super) fn quote(&self, range: Range<usize>) -> Option<&str> {
        let hits = self.selected(range);
        self.display
            .get(hits.first()?.display.start..hits.last()?.display.end)
    }
}

impl Layout {
    pub(super) fn row_for(&self, offset: usize) -> Option<usize> {
        if offset > self.bytes {
            return None;
        }
        (!self.rows.is_empty()).then(|| {
            self.rows
                .partition_point(|row| row.start <= offset)
                .saturating_sub(1)
        })
    }

    pub(super) fn position_for(&self, offset: usize) -> Option<(usize, u16)> {
        let row = self.row_for(offset)?;
        let positions = &self.positions[self.rows[row].glyphs.clone()];
        let i = positions.partition_point(|position| position.bytes.end <= offset);
        let column = if let Some(position) = positions.get(i) {
            position.cells.start
        } else {
            positions.last().map_or(0, |position| position.cells.end)
        };
        Some((row, column))
    }

    pub(super) fn offset_for(&self, row: usize, column: u16) -> Option<usize> {
        let final_row = row == self.rows.len().saturating_sub(1);
        let row = self.rows.get(row)?;
        let positions = &self.positions[row.glyphs.clone()];
        let i = positions.partition_point(|position| position.cells.end <= column);
        Some(if let Some(position) = positions.get(i) {
            position.bytes.start
        } else if final_row {
            self.bytes
        } else {
            positions.last().map_or(row.start, |last| last.bytes.start)
        })
    }
}
