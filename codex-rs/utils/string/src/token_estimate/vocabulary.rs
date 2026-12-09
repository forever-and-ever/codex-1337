//! Membership only: direct two-byte dispatch and a packed, minimal acyclic word automaton.
const WORDS: &[[u8; 4]] = include_bytes!("o200k.dawg").as_chunks::<4>().0;

fn longest(bytes: &[u8]) -> usize {
    let [first, second, tail @ ..] = bytes else {
        return 1;
    };
    let pair = u16::from_le_bytes([*first, *second]);
    let mut state = u32::from_le_bytes(WORDS[usize::from(pair)]);
    let mut best = 1 + (state as usize & 1);
    for (i, &c) in tail.iter().enumerate() {
        if state < 2 {
            break;
        }
        let edge = WORDS[65536 + (state >> 1) as usize + usize::from(c)];
        if edge[0] != c {
            break;
        }
        state = u32::from_le_bytes(edge) >> 8;
        if state & 1 != 0 {
            best = i + 3;
        }
    }
    best
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | 9..=13)
}
fn punct(b: u8) -> bool {
    !space(b) && !b.is_ascii_alphanumeric()
}

// ASCII projection of o200k's pre-tokenization. Only called for a nonempty ASCII horizon.
fn ascii_span(s: &[u8]) -> usize {
    let first = s[0];
    let prefix = usize::from(
        !first.is_ascii_alphanumeric()
            && !matches!(first, b'\n' | b'\r')
            && s.get(1).is_some_and(u8::is_ascii_alphabetic),
    );
    if s[prefix].is_ascii_alphabetic() {
        let mut i = prefix;
        while s.get(i).is_some_and(u8::is_ascii_uppercase) {
            i += 1;
        }
        while s.get(i).is_some_and(u8::is_ascii_lowercase) {
            i += 1;
        }
        if let [b'\'', a, rest @ ..] = &s[i..] {
            match a.to_ascii_lowercase() {
                b's' | b't' | b'm' | b'd' => i += 2,
                b'r' | b'v' if rest.first().is_some_and(|b| b.eq_ignore_ascii_case(&b'e')) => {
                    i += 3;
                }
                b'l' if rest.first().is_some_and(|b| b.eq_ignore_ascii_case(&b'l')) => i += 3,
                _ => {}
            }
        }
        return i;
    }
    if first.is_ascii_digit() {
        return s.iter().take(3).take_while(|b| b.is_ascii_digit()).count();
    }
    if punct(first) || (first == b' ' && s.get(1).is_some_and(|&b| punct(b))) {
        let mut i = usize::from(first == b' ');
        while s.get(i).is_some_and(|&b| punct(b)) {
            i += 1;
        }
        while matches!(s.get(i), Some(b'\r' | b'\n' | b'/')) {
            i += 1;
        }
        return i;
    }
    let mut i = 0;
    let mut newline = 0;
    while s.get(i).is_some_and(|&b| space(b)) {
        if matches!(s[i], b'\n' | b'\r') {
            newline = i + 1;
        }
        i += 1;
    }
    if newline != 0 {
        newline
    } else if i < s.len() && i > 1 {
        i - 1
    } else {
        i
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "token lengths and counts in a sampled window are small"
)]
pub(super) fn window(bytes: &[u8], start: usize, end: usize, ascii: bool) -> f64 {
    let mut i = start.saturating_sub(12);
    let horizon = end + (bytes.len() - end).min(128);
    let split = ascii || bytes[i..horizon].is_ascii();
    let mut whole = 0usize;
    let mut fractional = 0.0;
    while i < end {
        let span = if split {
            i + ascii_span(&bytes[i..horizon])
        } else {
            bytes.len()
        };
        while i < span && i < end {
            let len = if split && (span == i + 1 || bytes[i].is_ascii_digit()) {
                span - i
            } else {
                longest(&bytes[i..span])
            };
            let next = i + len;
            if i >= start && next <= end {
                whole += 1;
            } else if next > start {
                fractional += (next.min(end) - i.max(start)) as f64 / len as f64;
            }
            i = next;
        }
    }
    whole as f64 + fractional
}
