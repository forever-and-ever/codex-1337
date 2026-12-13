//! Liveness is paint over immutable header geometry, never captured text or a layout revision.

use super::BulletSite;
use super::HeaderRows;
use super::TextLayout;
use crate::motion::MotionMode;
use crate::motion::ReducedMotionIndicator;
use crate::transcript_view::TranscriptView;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

impl HeaderRows {
    pub(in crate::transcript_view) fn with_bullet(
        mut self,
        motion: Option<MotionMode>,
        width: u16,
    ) -> Self {
        let Some(motion) = motion else {
            return self;
        };
        let Some(line) = self.lines.first() else {
            return self;
        };
        let Some(source) = &line.source else {
            return self;
        };
        let text = line.line.to_string();
        let Some(label) = text.get(..source.prefix_bytes + source.range.len()) else {
            return self;
        };
        let column = label.width() + 1;
        let limit = self
            .controls
            .iter()
            .filter(|control| control.row == 0)
            .map(|control| control.columns.start)
            .min()
            .unwrap_or(width)
            .min(width);
        // Use existing title padding. A narrow header clips the bullet, never a control or title.
        if column < usize::from(limit)
            && let Ok(column) = u16::try_from(column)
        {
            self.bullet_site = Some(BulletSite {
                row: 0,
                column,
                motion,
            });
        }
        self
    }

    pub(in crate::transcript_view) fn with_gutter_bullet(
        mut self,
        motion: Option<MotionMode>,
    ) -> Self {
        use crate::transcript_geometry::CONTROL_COLUMN;
        use crate::transcript_geometry::CONTROL_COLUMNS;

        // Paint over the triangle; the fold keeps its ordinary three-column hit target.
        self.bullet_site = motion.map(|motion| BulletSite {
            row: 0,
            column: CONTROL_COLUMN + CONTROL_COLUMNS / 2,
            motion,
        });
        self
    }
}

impl TextLayout {
    pub(in crate::transcript_view) fn with_bullet_site(mut self, mut site: BulletSite) -> Self {
        if let Some(row) = self.row_for_input_line(site.row) {
            site.row = row;
            self.heading.bullet_sites.push(site);
        }
        self
    }

    pub(super) fn rewrap_bullet_sites(&self, layout: &mut Self, header_lines: usize) {
        for site in &self.heading.bullet_sites {
            let Some(line) = self.rows[site.row]
                .logical_line
                .and_then(|line| line.checked_sub(header_lines))
            else {
                continue;
            };
            if let Some(row) = layout
                .rows
                .iter()
                .position(|row| row.logical_line == Some(line))
            {
                layout
                    .heading
                    .bullet_sites
                    .push(BulletSite { row, ..*site });
            }
        }
    }

    pub(in crate::transcript_view) fn has_animated_bullet(&self, row: usize) -> bool {
        self.heading.bullet_sites.iter().any(|site| {
            site.row == row && site.column < self.width && site.motion == MotionMode::Animated
        })
    }

    pub(in crate::transcript_view) fn paint_bullets(
        &self,
        area: Rect,
        buf: &mut Buffer,
        start_row: usize,
        motion: MotionMode,
    ) {
        for site in &self.heading.bullet_sites {
            let Some(row) = site
                .row
                .checked_sub(start_row)
                .and_then(|row| u16::try_from(row).ok())
                .filter(|row| *row < area.height)
            else {
                continue;
            };
            if site.column >= area.width {
                continue;
            }
            let mode = if motion == MotionMode::Animated {
                site.motion
            } else {
                MotionMode::Reduced
            };
            if let Some(span) =
                crate::motion::activity_indicator(None, mode, ReducedMotionIndicator::StaticBullet)
            {
                buf.set_span(area.x + site.column, area.y + row, &span, 1);
            }
        }
    }
}

impl TranscriptView {
    pub(in crate::transcript_view) fn paint_bullets(&self, buf: &mut Buffer) {
        let motion = if self.is_following()
            && self.snapshot().is_none()
            && self
                .cache
                .frames
                .as_ref()
                .is_none_or(|frames| frames.mode() == crate::tui::PresentationMode::Normal)
        {
            MotionMode::Animated
        } else {
            MotionMode::Reduced
        };
        for (visible, y) in self.visible.iter().zip(self.area.top()..self.area.bottom()) {
            visible.layout.paint_bullets(
                Rect::new(self.area.x, y, self.area.width, 1),
                buf,
                visible.row,
                motion,
            );
        }
    }
}
