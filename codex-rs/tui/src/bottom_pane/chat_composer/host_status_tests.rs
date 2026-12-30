use super::composer;
use super::render_status;
use crate::bottom_pane::ComposerRenderOptions;
use crate::host_session;
use pretty_assertions::assert_eq;
use ratatui::layout::Rect;
use ratatui::text::Line;

#[test]
fn host_badge_shares_the_status_row_without_covering_text_or_hit_targets() {
    let mut editor = composer();
    editor.set_status_line(Some(Line::from("tui-42 · model").into()));
    for (mark, expected) in [
        (None, " HOST  tui-42 · model"),
        (Some("[a]"), " HOST  [a]  tui-42 · model"),
    ] {
        let options = ComposerRenderOptions {
            separate_status_line: true,
            hint_placement: crate::bottom_pane::ComposerHintPlacement::ScreenHeader,
            status_start: host_session::status_start(None),
            status_badge: mark,
            ..Default::default()
        };
        for width in [1, 6, 7, 8, 80] {
            let area = Rect::new(0, 0, width, 12);
            let (mut buffer, _) = render_status(&editor, area, options);
            host_session::paint(area, &mut buffer, None);
            let row = area.bottom() - 1;
            let text: String = (0..width).map(|x| buffer[(x, row)].symbol()).collect();
            if width == 80 {
                assert!(text.starts_with(expected), "{text:?}");
                let hit_area = editor.status_line_area();
                assert_eq!(hit_area.y, row);
                assert_eq!(usize::from(hit_area.x), text.find("tui-42").unwrap());
            } else {
                assert!(text.starts_with(&" HOST  "[..usize::from(width.min(7))]));
            }
        }
    }
}
