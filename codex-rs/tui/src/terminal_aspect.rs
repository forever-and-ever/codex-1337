use crossterm::terminal::window_size;
use ratatui::layout::Rect;
use ratatui::layout::Size;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct AspectCache {
    size: Size,
    aspect: Aspect,
}

impl AspectCache {
    pub(crate) fn new(area: Rect, aspect: Aspect) -> Self {
        Self {
            size: area.as_size(),
            aspect,
        }
    }

    pub(crate) fn get(&mut self, area: Rect) -> Aspect {
        if self.size != area.as_size() {
            *self = Self::new(area, Aspect::detect());
        }
        self.aspect
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Aspect {
    pub(crate) width: u32,
    pub(crate) height: u32,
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
        let width = u32::from(size.width) * u32::from(size.rows);
        let height = u32::from(size.height) * u32::from(size.columns);
        if width == 0 || height == 0 {
            Self::default()
        } else {
            Self { width, height }
        }
    }

    pub(crate) fn favors_rail(self, area: Rect) -> bool {
        area.width >= 3
            && u64::from(area.width) * u64::from(self.width) * 4
                >= u64::from(area.height) * u64::from(self.height) * 5
    }
}
