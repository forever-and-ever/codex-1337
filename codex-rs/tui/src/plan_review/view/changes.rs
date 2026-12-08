use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Widget;

use crate::key_hint::KeyBindingListExt;
use crate::keymap::PagerKeymap;
use crate::keymap::user_bindings;
use crate::plan_diff::PlanDiff;
use crate::wrapping::word_wrap_lines;

use super::Action;

#[derive(Default)]
pub(super) enum Comparison {
    #[default]
    Pending,
    PendingInPlan,
    FirstPlan,
    Unavailable(String),
    Available {
        changes: Box<Changes>,
        surface: Surface,
    },
}

pub(super) enum Surface {
    Plan,
    Changes,
}

impl Comparison {
    pub(super) fn keep_plan(&mut self) {
        if matches!(self, Self::Pending) {
            *self = Self::PendingInPlan;
        }
    }

    pub(super) fn shown(&self) -> Option<&Changes> {
        match self {
            Self::Available {
                changes,
                surface: Surface::Changes,
            } => Some(changes),
            _ => None,
        }
    }

    pub(super) fn shown_mut(&mut self) -> Option<&mut Changes> {
        match self {
            Self::Available {
                changes,
                surface: Surface::Changes,
            } => Some(changes),
            _ => None,
        }
    }

    pub(super) fn toggle(&mut self) {
        if let Self::Available { surface, .. } = self {
            *surface = match *surface {
                Surface::Plan => Surface::Changes,
                Surface::Changes => Surface::Plan,
            };
        }
    }

    pub(super) fn notice(&self) -> Option<&str> {
        match self {
            Self::Pending | Self::PendingInPlan => Some("Looking for the previous plan…"),
            Self::Unavailable(reason) => Some(reason),
            _ => None,
        }
    }
}

pub(super) struct Changes {
    diff: PlanDiff,
    keymap: PagerKeymap,
    hunk: usize,
    page: Page,
}

#[derive(Default)]
struct Page {
    area: Rect,
    top: usize,
    rows: Vec<Line<'static>>,
}

impl Changes {
    pub(super) fn new(diff: PlanDiff, keymap: PagerKeymap) -> Self {
        Self {
            diff,
            keymap,
            hunk: 0,
            page: Page::default(),
        }
    }

    pub(super) fn heading(&self) -> String {
        let count = self.diff.hunks().len();
        if count == 0 {
            "Changes".to_owned()
        } else {
            format!("Changes {}/{count}", self.hunk + 1)
        }
    }

    pub(super) fn hints(&self) -> [String; 2] {
        let hunk = self.diff.hunks().get(self.hunk);
        let movement = match hunk {
            Some(hunk) if hunk.current_offset.is_some() => "Enter: jump to plan text",
            Some(_) => "Removed text cannot be annotated",
            None => "",
        };
        let action = if self.diff.hunks().len() > 1 {
            format!("[/]: prev/next change · {movement}")
        } else {
            movement.to_owned()
        };
        let keys = [&self.keymap.page_up, &self.keymap.page_down]
            .into_iter()
            .filter_map(|keys| user_bindings(keys).first())
            .map(crate::key_hint::KeyBinding::display_label)
            .collect::<Vec<_>>()
            .join("/");
        let controls = if keys.is_empty() || hunk.is_none() {
            "Ctrl+S: send all · Esc: close".to_owned()
        } else {
            format!("{keys}: scroll · Ctrl+S: send all · Esc: close")
        };
        [action, controls]
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Action {
        let KeyEvent {
            code,
            modifiers,
            kind,
            ..
        } = key;
        if modifiers == KeyModifiers::NONE {
            match code {
                KeyCode::Char('[') => {
                    self.select(self.hunk.saturating_sub(1));
                    return Action::Stay;
                }
                KeyCode::Char(']') => {
                    self.select((self.hunk + 1).min(self.diff.hunks().len().saturating_sub(1)));
                    return Action::Stay;
                }
                KeyCode::Enter if kind == KeyEventKind::Press => {
                    return self
                        .diff
                        .hunks()
                        .get(self.hunk)
                        .and_then(|hunk| hunk.current_offset)
                        .map_or(Action::Stay, Action::JumpToChange);
                }
                _ => {}
            }
        }
        if self.keymap.close.is_pressed(key) || plain_press(key, KeyCode::Esc) {
            return Action::Close;
        }
        if kind == KeyEventKind::Press
            && code == KeyCode::Char('s')
            && modifiers == KeyModifiers::CONTROL
        {
            return Action::Send;
        }
        let height = isize::try_from(self.page.area.height.max(1)).unwrap_or(isize::MAX);
        let half = height - height / 2;
        let keymap = &self.keymap;
        for (bindings, delta) in [
            (&keymap.scroll_up, -1),
            (&keymap.scroll_down, 1),
            (&keymap.page_up, -height),
            (&keymap.page_down, height),
            (&keymap.half_page_up, -half),
            (&keymap.half_page_down, half),
            (&keymap.jump_top, isize::MIN),
            (&keymap.jump_bottom, isize::MAX),
        ] {
            if bindings.is_pressed(key) {
                self.page.scroll(delta);
                break;
            }
        }
        Action::Stay
    }

    pub(super) fn mouse(&mut self, mouse: MouseEvent) -> Action {
        if self
            .page
            .area
            .contains(Position::new(mouse.column, mouse.row))
        {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.page.scroll(-3),
                MouseEventKind::ScrollDown => self.page.scroll(3),
                _ => {}
            }
        }
        Action::Stay
    }

    pub(super) fn paint(&mut self, area: Rect, buf: &mut Buffer) {
        if area.width != self.page.area.width {
            let width = usize::from(area.width);
            self.page.rows = if width == 0 {
                Vec::new()
            } else if let Some(hunk) = self.diff.hunks().get(self.hunk) {
                word_wrap_lines(&hunk.lines, width)
            } else {
                word_wrap_lines(self.diff.lines().cloned(), width)
            };
        }
        self.page.area = area;
        self.page.scroll(0);
        for (y, line) in (area.y..area.bottom()).zip(&self.page.rows[self.page.top..]) {
            line.render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    fn select(&mut self, hunk: usize) {
        if hunk != self.hunk {
            self.hunk = hunk;
            self.page = Page::default();
        }
    }
}

impl Page {
    fn scroll(&mut self, delta: isize) {
        self.top = self.top.saturating_add_signed(delta).min(
            self.rows
                .len()
                .saturating_sub(usize::from(self.area.height)),
        );
    }
}

pub(super) fn plain_press(event: KeyEvent, code: KeyCode) -> bool {
    event.kind == KeyEventKind::Press && event.code == code && event.modifiers.is_empty()
}
