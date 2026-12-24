//! Preserve startup terminal input while filtering completed terminal-color replies.

const MAX_REPLAYED_OSC_BYTES: usize = 1024;

/// Track completed color frames separately from their RGB value, without treating paste as replies.
#[cfg(unix)]
pub(super) fn pending_color_replies(input: &[u8]) -> crossterm::event::PendingColorReplies {
    let mut pending = crossterm::event::PendingColorReplies {
        foreground: true,
        background: true,
    };
    let mut cursor = 0;
    let mut inside_paste = false;
    while cursor < input.len() {
        let rest = &input[cursor..];
        if inside_paste {
            if rest.starts_with(b"\x1b[201~") {
                inside_paste = false;
                cursor += 6;
            } else {
                cursor += 1;
            }
            continue;
        }
        if rest.starts_with(b"\x1b[200~") {
            inside_paste = true;
            cursor += 6;
            continue;
        }
        if rest.starts_with(b"\x1b]")
            && let Some(end) = complete_color_frame_end(rest)
        {
            if rest.starts_with(b"\x1b]10;") {
                pending.foreground = false;
            } else if rest.starts_with(b"\x1b]11;") {
                pending.background = false;
            }
            cursor += end;
        } else {
            cursor += 1;
        }
    }
    pending
}

#[cfg(unix)]
fn complete_color_frame_end(input: &[u8]) -> Option<usize> {
    let limit = input.len().min(MAX_REPLAYED_OSC_BYTES);
    for i in 2..limit {
        match input[i] {
            0x07 => return Some(i + 1),
            0x03 | 0x04 => return None,
            0x1b => return (i + 1 < limit && input[i + 1] == b'\\').then_some(i + 2),
            _ => {}
        }
    }
    None
}

/// Input preserved after probing, including replies consumed inside bracketed paste.
pub(super) struct StartupInput {
    pub(super) replay: Vec<u8>,
    pub(super) implicit_bidi: Option<bool>,
    pub(super) kitty_graphics: bool,
    pub(super) pending_color_replies: crossterm::event::PendingColorReplies,
}

/// Return typeahead, terminal capabilities, and the color replies still outstanding.
///
/// Keep bounded incomplete OSC prefixes so unread continuations stay parser-framed.
pub(super) fn parse_startup_input(input: &[u8], probe_direct_modes: bool) -> StartupInput {
    const PASTE_START: &[u8] = b"\x1b[200~";
    const PASTE_END: &[u8] = b"\x1b[201~";

    let mut pending_color_replies = pending_color_replies(input);
    let mut replay = Vec::with_capacity(input.len());
    let mut cursor = 0;
    let mut inside_paste = false;
    let mut implicit_bidi = None;
    let mut kitty_graphics = false;
    while cursor < input.len() {
        if super::bracketed_paste::reply(&input[cursor..]).is_some() {
            cursor += super::bracketed_paste::REPLY_LEN;
            continue;
        }
        if input
            .get(cursor..cursor + 11)
            .is_some_and(|report| super::alternate_scroll_report(report).is_some())
        {
            cursor += 11;
            continue;
        }
        if probe_direct_modes
            && let Some([0x1b, b'[', b'8', b';', mode @ b'0'..=b'4', b'$', b'y']) =
                input.get(cursor..cursor + 7)
        {
            // DECRPM 0 is unrecognized, 1/3 are set, and 2/4 are reset.
            implicit_bidi = (*mode != b'0').then_some(matches!(*mode, b'1' | b'3'));
            cursor += 7;
            continue;
        }
        if inside_paste {
            if input[cursor..].starts_with(PASTE_END) {
                replay.extend_from_slice(PASTE_END);
                cursor += PASTE_END.len();
                inside_paste = false;
            } else if let Some((slot, _)) = [(10, b"\x1b]10;"), (11, b"\x1b]11;")]
                .into_iter()
                .find(|(_, prefix)| input[cursor..].starts_with(*prefix))
                && let Some((end, terminator_len)) = super::osc_payload_end(
                    &input[cursor + 2..input.len().min(cursor + MAX_REPLAYED_OSC_BYTES)],
                )
                && let response = &input[cursor..cursor + 2 + end + terminator_len]
                && !response
                    .windows(PASTE_END.len())
                    .any(|window| window == PASTE_END)
                && super::parse_osc_color(response, slot).is_some()
            {
                // These RGB replies are consumed rather than replayed as paste, so
                // the live reader must not keep waiting for the same slots.
                if slot == 10 {
                    pending_color_replies.foreground = false;
                } else {
                    pending_color_replies.background = false;
                }
                cursor += 2 + end + terminator_len;
            } else {
                replay.push(input[cursor]);
                cursor += 1;
            }
            continue;
        }

        if probe_direct_modes
            && let Some(payload) = input[cursor..].strip_prefix(b"\x1b_Gi=31;")
            && let Some(end) = payload
                .iter()
                .take(192)
                .position(|byte| !matches!(byte, 32..=126))
            && payload[end..].starts_with(b"\x1b\\")
        {
            kitty_graphics |= &payload[..end] == b"OK";
            cursor += b"\x1b_Gi=31;".len() + end + 2;
            continue;
        }
        if input[cursor..].starts_with(PASTE_START) {
            replay.extend_from_slice(PASTE_START);
            cursor += PASTE_START.len();
            inside_paste = true;
            continue;
        }

        if input[cursor..].starts_with(b"\x1b]") {
            if let Some((end, terminator_len)) = super::osc_payload_end(&input[cursor + 2..]) {
                cursor += 2 + end + terminator_len;
                continue;
            }
            let end = input.len().min(cursor + MAX_REPLAYED_OSC_BYTES);
            replay.extend_from_slice(&input[cursor..end]);
            break;
        }

        replay.push(input[cursor]);
        cursor += 1;
    }
    StartupInput {
        replay,
        implicit_bidi,
        kitty_graphics,
        pending_color_replies,
    }
}

#[cfg(test)]
#[path = "startup_replay_tests.rs"]
mod tests;
