//! A fresh rank band turns a conditional SQL UPDATE into a single-use claim:
//! a moved row is above the old maximum, so a repeated ID cannot match it.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Reorder<'a> {
    pending: &'a [String],
    old_max: i64,
    assigned: i64,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Move<'a> {
    pub(super) id: &'a str,
    pub(super) old_max: i64,
    pub(super) rank: i64,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Reorder<'_> {
    pub(super) closed spec fn rest(&self) -> Seq<String> { self.pending@ }
    pub(super) closed spec fn ceiling(&self) -> i64 { self.old_max }
    pub(super) closed spec fn last(&self) -> i64 { self.assigned }

    pub(super) closed spec fn valid(&self) -> bool {
        self.old_max <= self.assigned && self.assigned as int + self.pending@.len() <= i64::MAX
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Reserve exactly a full queue in representable fresh ranks")]
        (out is Some) == (rows == ids@.len() && old_max as int + ids@.len() <= i64::MAX),
        out is Some ==> out->Some_0.valid() && (out->Some_0).rest() == ids@
            && (out->Some_0).ceiling() == old_max && (out->Some_0).last() == old_max,
))]
pub(super) fn plan(rows: i64, old_max: i64, ids: &[String]) -> Option<Reorder<'_>> {
    if i64::try_from(ids.len()).ok()? != rows {
        return None;
    }
    old_max.checked_add(rows)?;
    Some(Reorder {
        pending: ids,
        old_max,
        assigned: old_max,
    })
}

impl<'a> Reorder<'a> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires old(self).valid(),
        ensures
            final(self).valid(),
            #![verifier::proof_note("Move the requested head once, strictly above every prior rank")]
            match out {
                None => old(self).rest().len() == 0 && *final(self) == *old(self),
                Some(m) => {
                    &&& old(self).rest().len() > 0
                    &&& m.id@ == old(self).rest()[0]@
                    &&& m.old_max == old(self).ceiling() == final(self).ceiling()
                    &&& m.old_max < m.rank
                    &&& m.rank == old(self).last() + 1
                    &&& final(self).last() == m.rank
                    &&& final(self).rest() == old(self).rest().drop_first()
                },
            },
    ))]
    pub(super) fn next(&mut self) -> Option<Move<'a>> {
        let (id, rest) = self.pending.split_first()?;
        self.pending = rest;
        self.assigned += 1;
        Some(Move {
            id: id.as_str(),
            old_max: self.old_max,
            rank: self.assigned,
        })
    }
}
