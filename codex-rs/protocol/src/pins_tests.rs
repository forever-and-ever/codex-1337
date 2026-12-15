use super::*;

#[test]
fn revisions_track_changes_and_replacement_preserves_order() -> Result<(), String> {
    let mut board = PinBoard::default();
    for key in ["A", "B", "C", "D"] {
        assert!(board.set(key, key)?);
    }
    assert!(!board.set("B", "B")?);
    assert!(board.set("B", "second")?);
    assert!(!board.set("Z", "")?);
    assert!(board.set("E", "fifth").is_err());
    assert_eq!(board.revision, 5);
    assert!(board.set("A", "")?);
    assert!(board.set("A", "last")?);
    assert_eq!(
        board
            .pins
            .iter()
            .map(|pin| pin.key.as_str())
            .collect::<Vec<_>>(),
        ["B", "C", "D", "A"]
    );
    assert_eq!(board.revision, 7);
    Ok(())
}

#[test]
fn pin_limits_are_terminal_safe_and_fail_atomically() -> Result<(), String> {
    let mut board = PinBoard::default();
    let exact = format!("a{}", "\u{0301}".repeat(2047));
    // Width is per grapheme, not per scalar; joined emoji occupy two cells.
    assert!(board.set("status", &"👩‍💻".repeat(24))?);
    assert!(board.set("status", &"ｶﾞ".repeat(24))?);
    assert!(board.set("status", &format!("{exact}b"))?);
    assert!(board.set("status", &format!("progress{}", "\n".repeat(MAX_LINES - 1)))?);
    let url = format!("https://example.org/{}", "a".repeat(200));
    let label = "界".repeat(24);
    let linked = format!("[**{label}**]({url})");
    assert!(board.set("status", &linked)?);
    assert_eq!(board.pins[0].text, linked);
    let before = board.clone();
    for (key, text) in [
        ("", "visible".into()),
        ("bad.key", "visible".into()),
        ("status", "\u{2800}\u{3000}\n ".into()),
        ("status", "\u{0301}detached".into()),
        ("status", "escape \x1b[1m".into()),
        ("status", "override \u{202e}text".into()),
        ("status", "separator \u{2028}text".into()),
        ("status", "invisible \u{200b}text".into()),
        ("status", format!("[{label}!]({url})")),
        (
            "status",
            format!("[ok](https://example.org/{}bad)", '\u{202e}'),
        ),
        (
            "status",
            format!("[ok](https://example.org/{})", "x".repeat(MAX_TEXT_BYTES)),
        ),
        ("status", "👩‍💻".repeat(25)),
        ("status", "ｶﾞ".repeat(25)),
        ("status", format!("{exact}bc")),
        ("status", format!("progress{}", "\n".repeat(MAX_LINES))),
    ] {
        assert!(board.set(key, &text).is_err(), "{key:?} {text:?}");
        assert_eq!(board, before);
    }
    board.validate()?;
    board.pins.push(board.pins[0].clone());
    assert!(board.validate().is_err());
    Ok(())
}
