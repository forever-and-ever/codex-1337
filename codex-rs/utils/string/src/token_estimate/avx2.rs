//! AVX2 evaluates the same four signed Q6 scores as the scalar backend, 32 bytes at a time.
use super::MISSING;
use super::Q6;
use super::scalar;
use std::arch::x86_64::__m128i;
use std::arch::x86_64::__m256i;
use std::arch::x86_64::_mm256_add_epi64;
use std::arch::x86_64::_mm256_alignr_epi8;
use std::arch::x86_64::_mm256_and_si256;
use std::arch::x86_64::_mm256_blendv_epi8;
use std::arch::x86_64::_mm256_broadcastsi128_si256;
use std::arch::x86_64::_mm256_cmpeq_epi8;
use std::arch::x86_64::_mm256_cmpgt_epi8;
use std::arch::x86_64::_mm256_movemask_epi8;
use std::arch::x86_64::_mm256_or_si256;
use std::arch::x86_64::_mm256_permute2x128_si256;
use std::arch::x86_64::_mm256_sad_epu8;
use std::arch::x86_64::_mm256_set1_epi8;
use std::arch::x86_64::_mm256_setzero_si256;
use std::arch::x86_64::_mm256_shuffle_epi8;
use std::arch::x86_64::_mm256_srli_epi16;
use std::mem::transmute;

const BIAS: u8 = 96;
const ROWS: [[u8; 16]; 4] = {
    let mut rows = [[0; 16]; 4];
    let mut r = 0;
    while r < 4 {
        let mut c = 0;
        while c < 9 {
            let value = Q6[r][c] + BIAS as i16;
            assert!(value >= 0 && value <= 255);
            rows[r][c] = value.to_le_bytes()[0];
            c += 1;
        }
        r += 1;
    }
    rows
};

#[target_feature(enable = "avx2")]
fn lut(table: [u8; 16], index: __m256i) -> __m256i {
    // SAFETY: both are 16 contiguous bytes; all bit patterns are valid.
    let table = unsafe { transmute::<[u8; 16], __m128i>(table) };
    _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(table), index)
}

#[target_feature(enable = "avx2")]
fn classes(input: __m256i) -> __m256i {
    let mask = _mm256_set1_epi8(15);
    let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(input), mask);
    let lo = _mm256_and_si256(input, mask);
    let split = _mm256_cmpgt_epi8(
        lo,
        lut([0, 0, 0, 9, 0, 10, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0], hi),
    );
    let low = lut([0, 5, 3, 2, 6, 1, 6, 0, 7, 7, 7, 7, 8, 8, 8, 8], hi);
    let high = lut([0, 5, 6, 6, 1, 6, 0, 6, 7, 7, 7, 7, 8, 8, 8, 8], hi);
    let ctrl = _mm256_and_si256(
        _mm256_cmpeq_epi8(hi, _mm256_setzero_si256()),
        lut([5, 5, 5, 5, 5, 5, 5, 5, 5, 3, 4, 5, 5, 4, 5, 5], lo),
    );
    _mm256_blendv_epi8(
        _mm256_or_si256(_mm256_blendv_epi8(low, high, split), ctrl),
        _mm256_set1_epi8(5),
        _mm256_cmpeq_epi8(input, _mm256_set1_epi8(127)),
    )
}

/// Caller guarantees AVX2 and bounds start..end. The scalar tail includes real predecessors.
#[target_feature(enable = "avx2")]
pub(super) fn run<const HIGH: bool>(bytes: &[u8], start: usize, end: usize) -> (i64, usize) {
    let mut seed = [MISSING; 32];
    let n = start.min(3);
    for (slot, byte) in seed[32 - n..].iter_mut().zip(&bytes[start - n..start]) {
        *slot = super::class(*byte);
    }
    // SAFETY: array and vector are 32 contiguous bytes with no invalid bit patterns.
    let mut prev = unsafe { transmute::<[u8; 32], __m256i>(seed) };
    let mut sums = _mm256_setzero_si256();
    let (chunks, tail) = bytes[start..end].as_chunks::<32>();
    let mut high = 0;
    for &chunk in chunks {
        // SAFETY: as above; as_chunks guarantees a complete block without overread.
        let input = unsafe { transmute::<[u8; 32], __m256i>(chunk) };
        if HIGH {
            high += _mm256_movemask_epi8(input).cast_unsigned().count_ones() as usize;
        }
        let c = classes(input);
        let bridge = _mm256_permute2x128_si256::<0x21>(prev, c);
        let same1 = _mm256_cmpeq_epi8(c, _mm256_alignr_epi8::<15>(c, bridge));
        let same2 = _mm256_cmpeq_epi8(c, _mm256_alignr_epi8::<14>(c, bridge));
        let same3 = _mm256_cmpeq_epi8(c, _mm256_alignr_epi8::<13>(c, bridge));
        let late = _mm256_blendv_epi8(lut(ROWS[2], c), lut(ROWS[3], c), same3);
        let follow = _mm256_blendv_epi8(lut(ROWS[1], c), late, same2);
        let costs = _mm256_blendv_epi8(lut(ROWS[0], c), follow, same1);
        sums = _mm256_add_epi64(sums, _mm256_sad_epu8(costs, _mm256_setzero_si256()));
        prev = c;
    }
    // SAFETY: the four sums are 64-bit lanes; every lane bit pattern is valid.
    let lanes = unsafe { transmute::<__m256i, [i64; 4]>(sums) };
    let body = end - start - tail.len();
    let (tail_sum, tail_high) = scalar::<HIGH>(bytes, end - tail.len(), end);
    (
        lanes.into_iter().sum::<i64>() - i64::try_from(body).unwrap_or(i64::MAX) * i64::from(BIAS)
            + tail_sum,
        high + tail_high,
    )
}
