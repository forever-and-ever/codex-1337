use std::collections::HashMap;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::borrow::BorrowSpec;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::cmp::PartialEqSpec;

/// Links a durable queue disposition to its row and turn.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        serde::Serialize,
        serde::Deserialize,
        Debug,
        Clone,
        PartialEq,
        Eq,
        schemars::JsonSchema
    )
)]
pub struct QueuedInputReceipt {
    pub id: String,
    pub turn_id: String,
}

/// Only an accepted input can be continued as an interrupted turn.
/// Both dispositions retire the row.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub enum QueueDisposition {
    Input,
    Veto,
}

/// One canonical disposition per row, shared by live settlement and replay.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct QueueReceipts(HashMap<String, (String, QueueDisposition)>);

#[cfg(verus_keep_ghost)]
verus! {
impl QueueReceipts {
    pub closed spec fn entries(self) -> Map<String, (String, QueueDisposition)> { self.0@ }
    pub closed spec fn valid(&self) -> bool { vstd::std_specs::hash::hash_map_inv(&self.0) }

    pub open spec fn agrees(self, receipt: QueuedInputReceipt, d: QueueDisposition) -> bool {
        forall|k: String| #[trigger] self.entries().contains_key(k) && k@ == receipt.id@ ==>
            self.entries()[k].0@ == receipt.turn_id@ && self.entries()[k].1 == d
    }

    pub open spec fn contains(self, id: Seq<char>) -> bool {
        exists|k: String| #[trigger] self.entries().contains_key(k) && k@ == id
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures out.valid(), out.entries() == Map::<String, (String, QueueDisposition)>::empty(),
))]
pub fn empty_queue_receipts() -> QueueReceipts {
    QueueReceipts(HashMap::new())
}

impl QueueReceipts {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires self.valid(),
        ensures out == (self.entries().len() == 0),
    ))]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        requires self.valid(),
        ensures
            #![verifier::proof_note("Read exactly the recorded turn and disposition for this row")]
            out is Some == self.contains(id@),
            forall|k: String| #[trigger] self.entries().contains_key(k) && k@ == id@ ==>
                out is Some && self.entries()[k] == *(out->Some_0),
    ))]
    pub fn get(&self, id: &str) -> Option<&(String, QueueDisposition)> {
        let found = self.0.get(id);
        #[cfg(verus_keep_ghost)]
        proof! {
            if found is None && self.contains(id@) {
                let key = choose|k: String| #[trigger] self.0@.contains_key(k) && k@ == id@;
                assert(id.eq_spec(<String as BorrowSpec<str>>::borrow_spec(&key)));
            }
        }
        found
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        requires self.valid(),
        ensures
            #![verifier::proof_note("A veto cannot witness a resumable prompt")]
            ok == (exists|key: String| #[trigger] self.entries().contains_key(key)
                && key@ == id@ && self.entries()[key].0@ == turn@
                && self.entries()[key].1 is Input),
    ))]
    pub fn admitted(&self, id: &str, turn: &str) -> bool {
        matches!(self.get(id), Some((recorded, QueueDisposition::Input)) if recorded.as_str() == turn)
    }

    /// Exact replay succeeds without mutation. A different turn or a veto
    /// contradicting an input makes the whole history unsafe to use.
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        requires old(self).valid(),
        ensures
            final(self).valid(),
            #![verifier::proof_note("No later observation can replace the first disposition")]
            ok == old(self).agrees(receipt, disposition),
            final(self).entries() == if old(self).contains(receipt.id@) {
                old(self).entries()
            } else {
                old(self).entries().insert(receipt.id, (receipt.turn_id, disposition))
            },
            ok ==> final(self).contains(receipt.id@) && final(self).agrees(receipt, disposition),
    ))]
    #[must_use]
    pub fn record(&mut self, receipt: QueuedInputReceipt, disposition: QueueDisposition) -> bool {
        if let Some((turn, previous)) = self.get(receipt.id.as_str()) {
            return *turn == receipt.turn_id
                && matches!(
                    (previous, disposition),
                    (QueueDisposition::Input, QueueDisposition::Input)
                        | (QueueDisposition::Veto, QueueDisposition::Veto)
                );
        }
        self.0.insert(receipt.id, (receipt.turn_id, disposition));
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(!old(self).contains(receipt.id@));
            assert(self.entries() == old(self).entries().insert(receipt.id, (receipt.turn_id, disposition)));
            assert(self.entries().contains_key(receipt.id));
        }
        true
    }
}
