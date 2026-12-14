#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// The compressed frame ends at its trailer. Logical offsets address decoded JSONL.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) logical_start: u64,
    pub(super) logical_len: u64,
}

impl Span {
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires self.logical_start as int + self.logical_len <= u64::MAX,
        ensures result == self.logical_start as int + self.logical_len,
    ))]
    pub(super) fn logical_end(&self) -> u64 {
        self.logical_start + self.logical_len
    }
}

/// Only contiguous, representable logical ranges enter the seek index.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Default)]
pub(super) struct FrameIndex(Vec<Span>);

#[cfg(verus_keep_ghost)]
verus! {
impl View for FrameIndex {
    type V = Seq<Span>;
    closed spec fn view(&self) -> Seq<Span> { self.0@ }
}
pub(super) open spec fn end(xs: Seq<Span>, i: int) -> int {
    if i == 0 { 0 } else { xs[i - 1].logical_start as int + xs[i - 1].logical_len }
}

pub(super) open spec fn follows(xs: Seq<Span>, i: int) -> bool {
    xs[i].logical_start == end(xs, i) && end(xs, i + 1) <= u64::MAX
}
pub(super) open spec fn continuous(xs: Seq<Span>, n: int) -> bool {
    forall|i: int| 0 <= i < n ==>
        #[trigger] follows(xs, i)
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl FrameIndex {
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        ensures
            #![verifier::proof_note("Accept exactly a contiguous representable prefix")]
            (result is Some) == continuous(spans@, spans@.len() as int),
            result is Some ==> (result->Some_0)@ == spans@,
    ))]
    pub(super) fn from_spans(spans: Vec<Span>) -> Option<Self> {
        let mut logical = 0u64;
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant i <= spans.len(), logical == end(spans@, i as int), continuous(spans@, i as int),
            decreases spans.len() - i,
        ))]
        while i < spans.len() {
            let span = spans[i];
            #[cfg(verus_keep_ghost)]
            proof! { assert(continuous(spans@, spans@.len() as int) ==> follows(spans@, i as int)); }
            if span.logical_start != logical {
                return None;
            }
            logical = logical.checked_add(span.logical_len)?;
            i += 1;
        }
        Some(Self(spans))
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires continuous(self@, self@.len() as int),
        ensures result == end(self@, self@.len() as int),
    ))]
    pub(super) fn logical_end(&self) -> u64 {
        if self.0.is_empty() {
            return 0;
        }
        #[cfg(verus_keep_ghost)]
        proof! { assert(follows(self@, self@.len() - 1)); }
        let last = self.0[self.0.len() - 1];
        last.logical_end()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires continuous(old(self)@, old(self)@.len() as int),
        ensures
            continuous(final(self)@, final(self)@.len() as int),
            #![verifier::proof_note("Append only the next representable span")]
            result == (span.logical_start == end(old(self)@, old(self)@.len() as int)
                && span.logical_start as int + span.logical_len <= u64::MAX),
            final(self)@ == if result { old(self)@.push(span) } else { old(self)@ },
    ))]
    #[must_use]
    pub(super) fn push(&mut self, span: Span) -> bool {
        if span.logical_start != self.logical_end()
            || span.logical_start.checked_add(span.logical_len).is_none()
        {
            return false;
        }
        self.0.push(span);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall|i: int| 0 <= i < self@.len() implies #[trigger] follows(self@, i) by {
                if i < old(self)@.len() { assert(follows(old(self)@, i)); }
            }
        }
        true
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires continuous(self@, self@.len() as int),
        ensures
            #![verifier::proof_note("Find every logical byte in the closed prefix")]
            (result is Some) == (pos < end(self@, self@.len() as int)),
            result is Some ==> {
                let (i, span) = result->Some_0;
                &&& i < self@.len()
                &&& self@[i as int] == span
                &&& span.logical_start <= pos < span.logical_start as int + span.logical_len
            },
    ))]
    pub(super) fn locate(&self, pos: u64) -> Option<(usize, Span)> {
        if pos >= self.logical_end() {
            return None;
        }
        let spans = &self.0;
        let mut left = 0;
        let mut right = spans.len();
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                0 <= left <= right <= spans.len(),
                *spans == self.0,
                continuous(spans@, spans@.len() as int),
                end(spans@, left as int) <= pos,
                right == spans.len() || pos < end(spans@, right + 1),
                pos < end(spans@, spans@.len() as int),
            decreases right - left,
        ))]
        while left < right {
            #[cfg(verus_keep_ghost)]
            proof_decl! { let ghost width = right as int - left; }
            let mid = left + (right - left) / 2;
            #[cfg(verus_keep_ghost)]
            proof! { assert(follows(spans@, mid as int)); }
            let span = spans[mid];
            if span.logical_end() <= pos {
                left = mid + 1;
            } else {
                right = mid;
            }
            #[cfg(verus_keep_ghost)]
            proof! { assert(2 * (right as int - left) <= width); }
        }
        #[cfg(verus_keep_ghost)]
        proof! { assert(follows(spans@, left as int)); }
        Some((left, spans[left]))
    }

    #[cfg(test)]
    pub(super) fn as_slice(&self) -> &[Span] {
        &self.0
    }
}
