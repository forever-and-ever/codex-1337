use super::wrap_hint_rows;
use pretty_assertions::assert_eq;
use unicode_width::UnicodeWidthStr;

#[test]
fn wraps_whole_hints_using_display_width() {
    let hints = ["↑ 上", "↓ 下", "enter select"];
    assert_eq!(
        wrap_hint_rows(
            hints,
            /*width*/ 9,
            /*separator_width*/ 1,
            |hint| { UnicodeWidthStr::width(*hint) }
        ),
        vec![vec!["↑ 上", "↓ 下"], vec!["enter select"]]
    );
}

#[test]
fn retains_oversized_hints_and_an_empty_row() {
    assert_eq!(
        wrap_hint_rows(
            ["ctrl+x stop", "esc back"],
            /*width*/ 0,
            /*separator_width*/ 3,
            |hint| hint.len()
        ),
        vec![vec!["ctrl+x stop"], vec!["esc back"]]
    );
    assert_eq!(
        wrap_hint_rows(
            Vec::<String>::new(),
            /*width*/ 40,
            /*separator_width*/ 3,
            String::len
        ),
        vec![Vec::<String>::new()]
    );
}

#[test]
fn truncated_footer_hints_do_not_leave_click_targets() {
    use super::Hint;
    use super::render_row;

    let row = render_row(
        [
            Hint::Button {
                key: None,
                label: "返回",
                action: 1,
            },
            Hint::Key("↓".into(), "move".into()),
            Hint::Button {
                key: Some("enter".into()),
                label: "open",
                action: 2,
            },
        ],
        /*width*/ 15,
    );
    assert_eq!(row.line.to_string(), "返回 · ↓ move …");
    assert_eq!(row.targets, vec![(0..4, 1)]);
}
