use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn max_conversation_width_caps_the_owned_pane_without_moving_it() {
    let mut app = make_test_app().await;
    let wide = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 160, /*height*/ 24,
    );
    assert_eq!(app.conversation_area(wide), wide);

    app.local_settings.tui.max_conversation_width = Some(80);
    assert_eq!(app.conversation_area(wide), Rect { width: 80, ..wide });
    let narrower = Rect { width: 62, ..wide };
    assert_eq!(app.conversation_area(narrower), narrower);

    let inset = Rect::new(
        /*x*/ 20, /*y*/ 2, /*width*/ 100, /*height*/ 16,
    );
    let tui = crate::tui::test_support::make_test_tui().unwrap();
    app.prepare_conversation(wide, Some(inset), &tui.frame_requester());
    assert_eq!(app.conversation_area(wide), Rect { width: 80, ..inset });
    assert_eq!(
        app.conversation_area(narrower),
        inset.intersection(narrower)
    );
}
