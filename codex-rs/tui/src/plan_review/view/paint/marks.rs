use std::iter::Peekable;
use std::ops::Range;
use std::vec::IntoIter;

use ratatui::style::Color;
use ratatui::style::Style;

use crate::color::blend;
use crate::plan_review::ReviewNote;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::effective_stdout_color_level;
use crate::terminal_palette::rgb_color;
use crate::warpaint::Ground;
use crate::warpaint::ground_rgb;

const HUES: [((u8, u8, u8), Color); 6] = [
    ((235, 177, 77), Color::LightYellow),
    ((89, 168, 236), Color::LightBlue),
    ((229, 119, 179), Color::LightMagenta),
    ((91, 202, 156), Color::LightGreen),
    ((167, 147, 239), Color::LightCyan),
    ((241, 132, 95), Color::LightRed),
];

pub(super) struct Palette {
    ground: Option<(u8, u8, u8)>,
}

impl Palette {
    pub(super) fn new() -> Self {
        let color = matches!(
            effective_stdout_color_level(),
            StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256
        );
        Self {
            ground: color.then(|| ground_rgb(Ground::Dais)),
        }
    }

    pub(super) fn tint(&self, ids: &[u64]) -> Style {
        let hue = |id| HUES[usize::try_from(id % 6).unwrap_or_default()];
        let Some(first) = ids.first() else {
            return Style::default();
        };
        let (fg, bg) = if let Some(ground) = self.ground {
            let (r, g, b) = ids.iter().copied().map(hue).map(|(rgb, _)| rgb).fold(
                (0, 0, 0),
                |(r, g, b), (rr, gg, bb)| {
                    (
                        r + usize::from(rr),
                        g + usize::from(gg),
                        b + usize::from(bb),
                    )
                },
            );
            let mean = |c: usize| u8::try_from(c / ids.len()).unwrap_or_default();
            let bg = blend((mean(r), mean(g), mean(b)), ground, 0.78);
            // Compare WCAG contrast ratios against black and white.
            let linear = |c| {
                let c = f64::from(c) / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let (r, g, b) = bg;
            let luma = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
            let fg = if luma < 0.179 {
                Color::White
            } else {
                Color::Black
            };
            (fg, rgb_color(bg))
        } else {
            let bg = if ids.len() == 1 {
                hue(*first).1
            } else {
                Color::Gray
            };
            (Color::Black, bg)
        };
        Style::default().fg(fg).bg(bg)
    }
}

pub(super) struct Marks<'a> {
    pub(super) ids: Vec<u64>,
    pub(super) style: Style,
    pending: Peekable<IntoIter<&'a ReviewNote>>,
    active: Vec<&'a ReviewNote>,
    earliest_end: usize,
    palette: &'a Palette,
}

impl<'a> Marks<'a> {
    pub(super) fn new(notes: &'a [ReviewNote], palette: &'a Palette) -> Self {
        let mut pending = notes
            .iter()
            .filter(|note| !note.range.is_empty())
            .collect::<Vec<_>>();
        pending.sort_unstable_by_key(|note| note.range.start);
        Self {
            ids: Vec::new(),
            style: Style::default(),
            pending: pending.into_iter().peekable(),
            active: Vec::new(),
            earliest_end: usize::MAX,
            palette,
        }
    }

    pub(super) fn visit(&mut self, range: &Range<usize>) -> bool {
        let mut changed = false;
        if self.earliest_end <= range.start {
            self.active.retain(|note| note.range.end > range.start);
            self.earliest_end = self
                .active
                .iter()
                .map(|note| note.range.end)
                .min()
                .unwrap_or(usize::MAX);
            changed = true;
        }
        while let Some(note) = self.pending.next_if(|note| note.range.start < range.end) {
            if note.range.end > range.start {
                self.active.push(note);
                self.earliest_end = self.earliest_end.min(note.range.end);
                changed = true;
            }
        }
        if changed {
            self.ids.clear();
            self.ids.extend(self.active.iter().map(|note| note.id));
            self.ids.sort_unstable();
            self.style = self.palette.tint(&self.ids);
        }
        changed
    }
}

pub(super) fn intersects(left: &Range<usize>, right: &Range<usize>) -> bool {
    !left.is_empty() && !right.is_empty() && left.start < right.end && right.start < left.end
}
