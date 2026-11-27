//! End the transcript with a rule. When live work is visible, place reading controls above
//! its top rule and separate it from the working status with a second rule.

use std::cell::Cell;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::render::renderable::Renderable;
use crate::render::ruled_sections::HorizontalRule;

#[derive(Default)]
pub(crate) struct ComposerGap {
    /// The app paints its interactive live view into this reserved space after layout.
    pub(crate) live_height: u16,
    pub(crate) live_area: Cell<Rect>,
    /// The transcript has a hint or a reading control that needs its own row.
    pub(crate) needs_separator: bool,
    /// The hint row, filled during rendering; a fresh instance prevents reusing a hidden or
    /// clipped row.
    pub(crate) area: Cell<Rect>,
}

impl Renderable for ComposerGap {
    fn render(&self, mut area: Rect, buf: &mut Buffer) {
        self.area.set(Rect::default());
        self.live_area.set(Rect::default());
        if area.height < 2 {
            return;
        }
        // With no live panel, leave the reading controls under the transcript rule.
        if self.live_height == 0 {
            HorizontalRule.render(area, buf);
            self.area.set(Rect {
                y: area.y + 1,
                height: 1,
                ..area
            });
            return;
        }
        if self.needs_separator {
            self.area.set(Rect { height: 1, ..area });
            area.y += 1;
            area.height -= 1;
        }
        HorizontalRule.render(area, buf);
        area.y += 1;
        area.height -= 1;
        let live = self.live_height.min(area.height.saturating_sub(1));
        if live > 0 {
            self.live_area.set(Rect {
                height: live,
                ..area
            });
            HorizontalRule.render(
                Rect {
                    y: area.y + live,
                    height: 1,
                    ..area
                },
                buf,
            );
        }
    }

    fn desired_height(&self, _width: u16) -> u16 {
        self.live_height
            .saturating_add(2 + u16::from(self.live_height > 0 && self.needs_separator))
    }
}
