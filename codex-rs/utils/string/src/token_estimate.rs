//! Approximate ordinary o200k tokens without constructing a tokenizer or allocating token IDs.
//! A full-text byte-class control is corrected by greedy vocabulary matches in stratified windows.
//! This is neither a bound nor suitable for exact token comparisons or billing.

#[cfg(target_arch = "x86_64")]
mod avx2;
mod vocabulary;

const Q6: [[i16; 9]; 4] = [
    [64, 24, 106, 17, 19, 17, 47, 11, 11],
    [-10, 62, -20, 50, 21, 16, 27, 24, 15],
    [-17, 12, 5, -11, 18, 15, 5, 16, 15],
    [5, -3, 16, 0, 16, 15, 15, 15, 15],
];
const MISSING: u8 = 9;

fn class(b: u8) -> u8 {
    match b {
        b'a'..=b'z' => 0,
        b'A'..=b'Z' => 1,
        b'0'..=b'9' => 2,
        b' ' | b'\t' => 3,
        b'\n' | b'\r' => 4,
        0..=31 | 127 => 5,
        32..=126 => 6,
        128..=191 => 7,
        _ => 8,
    }
}

fn scalar<const HIGH: bool>(bytes: &[u8], start: usize, end: usize) -> (i64, usize) {
    let mut last = MISSING;
    let mut rung: usize = 0;
    let mut sum = 0;
    let mut high = 0;
    for (i, &b) in bytes[start.saturating_sub(3)..end].iter().enumerate() {
        let c = class(b);
        rung = if c == last { (rung + 1).min(3) } else { 0 };
        last = c;
        if i >= start.min(3) {
            sum += i64::from(Q6[rung][usize::from(c)]);
            high += usize::from(HIGH && !b.is_ascii());
        }
    }
    (sum, high)
}

fn control<const HIGH: bool>(bytes: &[u8], start: usize, end: usize) -> (i64, usize) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: runtime CPU detection above; both backends use bounds-checked slices.
        return unsafe { avx2::run::<HIGH>(bytes, start, end) };
    }
    scalar::<HIGH>(bytes, start, end)
}

/// Estimate tokens in visible UTF-8 text. Use the exact tokenizer when its result is a contract.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "fractional window counts are intentional; the final rounded value is clamped to the slice length"
)]
pub fn estimate_text_tokens(text: &str) -> usize {
    let bytes = text.as_bytes();
    let n = bytes.len();
    if n <= 1024 {
        return vocabulary::window(bytes, 0, n, false) as usize;
    }

    // Bound every integer lane sum even on inputs much larger than a context window.
    let mut total = 0.0;
    let mut non_ascii = 0;
    let mut start = 0;
    while start < n {
        let end = start + (n - start).min(1 << 26);
        let (sum, high) = control::<true>(bytes, start, end);
        total += sum as f64 / 64.0;
        non_ascii += high;
        start = end;
    }
    let (budget, strata) = if non_ascii >= n.div_ceil(8) {
        (4096, 16)
    } else {
        (1024, 8)
    };
    if n <= budget {
        return vocabulary::window(bytes, 0, n, non_ascii == 0) as usize;
    }
    let width = budget / strata;
    let boundary = |j| (n / strata) * j + (n % strata) * j / strata;
    let mut residual = 0.0;
    for j in 0..strata {
        let lo = boundary(j);
        let a = lo + (boundary(j + 1) - lo - width) / 2;
        let z = a + width;
        let count = vocabulary::window(bytes, a, z, non_ascii == 0);
        let (sum, _) = control::<false>(bytes, a, z);
        residual += (count - sum as f64 / 64.0) / width as f64;
    }
    ((total + residual / strata as f64 * n as f64).round_ties_even() as usize).clamp(1, n)
}

#[cfg(test)]
mod tests {
    use super::control;
    use super::scalar;

    #[test]
    fn vector_control_matches_scalar_with_real_predecessors_and_unaligned_tails() {
        let bytes: Vec<u8> = (0..=u8::MAX).flat_map(|b| [b; 5]).collect();
        for start in 0..64 {
            for end in [start + 1, start + 32, start + 65, bytes.len() - start] {
                assert_eq!(
                    control::<true>(&bytes, start, end),
                    scalar::<true>(&bytes, start, end)
                );
                assert_eq!(
                    control::<false>(&bytes, start, end),
                    (scalar::<true>(&bytes, start, end).0, 0)
                );
            }
        }
    }
}
