//! Preserve startup terminal input while filtering completed terminal-color replies.

const MAX_REPLAYED_OSC_BYTES: usize = 1024;

/// Preserve input and bracketed paste while omitting completed terminal-color replies.
///
/// Keep bounded incomplete OSC prefixes so unread continuations stay parser-framed.
pub(super) fn parse_startup_input(input: &[u8], probe_bidi: bool) -> (Vec<u8>, Option<bool>) {
    const PASTE_START: &[u8] = b"\x1b[200~";
    const PASTE_END: &[u8] = b"\x1b[201~";

    let mut replay = Vec::with_capacity(input.len());
    let mut cursor = 0;
    let mut inside_paste = false;
    let mut implicit_bidi = None;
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
        if probe_bidi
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
                cursor += 2 + end + terminator_len;
            } else {
                replay.push(input[cursor]);
                cursor += 1;
            }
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
    (replay, implicit_bidi)
}

#[cfg(test)]
#[path = "startup_replay_tests.rs"]
mod tests;
