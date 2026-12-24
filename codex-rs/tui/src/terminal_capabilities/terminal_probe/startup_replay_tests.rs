use super::MAX_REPLAYED_OSC_BYTES;
use super::parse_startup_input;
#[cfg(unix)]
use super::pending_color_replies;
use pretty_assertions::assert_eq;

#[test]
fn startup_replay_recovers_direct_reports_without_consuming_typeahead() {
    let input = b"left\x1b[8;2$y\x1b_Gi=31;OK\x1b\\right";
    let parsed = parse_startup_input(input, /*probe_direct_modes*/ true);
    assert_eq!(parsed.replay, b"leftright");
    assert_eq!(parsed.implicit_bidi, Some(false));
    assert!(parsed.kitty_graphics);
    let paste = b"\x1b[200~\x1b_Gi=31;OK\x1b\\\x1b[201~";
    let pasted = parse_startup_input(paste, true);
    assert_eq!(pasted.replay, paste);
    assert!(!pasted.kitty_graphics);
    let unprobed = parse_startup_input(input, /*probe_direct_modes*/ false);
    assert_eq!(unprobed.replay, input);
    assert_eq!(unprobed.implicit_bidi, None);
    assert!(!unprobed.kitty_graphics);
    let rejected = parse_startup_input(b"\x1b_Gi=31;EINVAL:bad request\x1b\\typed", true);
    assert!(!rejected.kitty_graphics);
    assert_eq!(rejected.replay, b"typed");
}

fn startup_replay_input(input: &[u8]) -> Vec<u8> {
    parse_startup_input(input, /*probe_direct_modes*/ false).replay
}

#[test]
fn startup_replay_bounds_oversized_osc_without_exposing_its_payload() {
    let mut input = b"typed\x1b]10;".to_vec();
    input.extend(std::iter::repeat_n(b'x', MAX_REPLAYED_OSC_BYTES));
    input.extend_from_slice(b"1\r");

    assert_eq!(
        startup_replay_input(&input),
        input[..b"typed".len() + MAX_REPLAYED_OSC_BYTES]
    );

    input.push(b'\x07');
    input.extend_from_slice(b"suffix");
    assert_eq!(startup_replay_input(&input), b"typedsuffix");
    assert_eq!(
        startup_replay_input(b"typed\x1b]10;partial\x1b"),
        b"typed\x1b]10;partial\x1b"
    );
}

#[test]
fn startup_replay_preserves_osc_looking_bracketed_paste() {
    let mut input = b"prefix\x1b[200~\x1b]10;".to_vec();
    input.extend(std::iter::repeat_n(b'x', 2_048));
    input.extend_from_slice(b"\x1b[201~suffix");

    assert_eq!(startup_replay_input(&input), input);
}

#[test]
fn startup_replay_omits_terminal_color_replies_interleaved_with_bracketed_paste() {
    let input = b"prefix\x1b[?2004;1$y\x1b[200~hello\x1b]10;rgb:eeee/eeee/eeee\x07 \
        \x1b[?2004;3$y\x1b]11;rgb:1111/1111/1111\x1b\\world\x1b[201~suffix";

    let parsed = parse_startup_input(input, /*probe_direct_modes*/ false);
    assert_eq!(parsed.replay, b"prefix\x1b[200~hello world\x1b[201~suffix");
    assert!(!parsed.pending_color_replies.foreground);
    assert!(!parsed.pending_color_replies.background);

    let unfinished_paste = b"\x1b[200~hello\x1b]10;rgb:eeee/eeee/eeee\x07 world";
    let parsed = parse_startup_input(unfinished_paste, /*probe_direct_modes*/ false);
    assert_eq!(parsed.replay, b"\x1b[200~hello world");
    assert!(!parsed.pending_color_replies.foreground);
    assert!(parsed.pending_color_replies.background);

    let unrelated_osc = b"\x1b[200~\x1b]52;preserve me\x07\x1b[201~";
    let parsed = parse_startup_input(unrelated_osc, /*probe_direct_modes*/ false);
    assert_eq!(parsed.replay, unrelated_osc);
    assert!(parsed.pending_color_replies.foreground);
    assert!(parsed.pending_color_replies.background);

    let response_after_paste = b"\x1b[200~\x1b]10;unfinished\x1b[201~suffix\x07";
    assert_eq!(
        startup_replay_input(response_after_paste),
        response_after_paste
    );
}

#[test]
fn bidi_replies_interleaved_with_paste_are_consumed_only_when_queried() {
    for (mode, implicit) in [
        (0, None),
        (1, Some(true)),
        (2, Some(false)),
        (3, Some(true)),
        (4, Some(false)),
    ] {
        let input = format!("typed\x1b[200~a\x1b[8;{mode}$yb\x1b[201~").into_bytes();
        let parsed = parse_startup_input(&input, /*probe_direct_modes*/ true);
        assert_eq!(
            (parsed.replay, parsed.implicit_bidi),
            (b"typed\x1b[200~ab\x1b[201~".to_vec(), implicit)
        );
        assert_eq!(startup_replay_input(&input), input);
    }
}

#[cfg(unix)]
#[test]
fn pending_color_tracks_each_complete_slot_without_requiring_rgb() {
    let pending = pending_color_replies(b"\x1b]10;unsupported\x07\x1b]11;");
    assert!(!pending.foreground);
    assert!(pending.background);
    let pending = pending_color_replies(b"\x1b]11;unsupported\x1b\\");
    assert!(pending.foreground);
    assert!(!pending.background);
}

#[cfg(unix)]
#[test]
fn pending_color_interrupted_reply_does_not_consume_the_next_frame() {
    let pending = pending_color_replies(b"\x1b]10;partial\x1b]11;unsupported\x07");
    assert!(pending.foreground);
    assert!(!pending.background);
    let pending = pending_color_replies(b"\x1b]10;partial\x1b[200~\x1b]11;text\x07\x1b[201~");
    assert!(pending.foreground);
    assert!(pending.background);
}

#[cfg(unix)]
#[test]
fn pending_color_paste_and_interrupted_replies_stay_pending() {
    for input in [
        b"\x1b[200~\x1b]10;rgb:1111/2222/3333\x07\x1b]11;x\x07\x1b[201~".as_slice(),
        b"\x1b]10;rgb:1111\x1bX",
    ] {
        let pending = pending_color_replies(input);
        assert!(pending.foreground);
        assert!(pending.background);
    }
}

#[test]
fn alternate_scroll_probe_response_is_not_replayed_as_input() {
    let parsed = parse_startup_input(
        b"before\x1b[?1007;1$yafter",
        /*probe_direct_modes*/ false,
    );
    assert_eq!(parsed.replay, b"beforeafter");
}
