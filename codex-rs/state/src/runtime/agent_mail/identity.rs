//! A retry proposes another item ID. Only the ID already in the inbox can win.
//! A terminal row sheds its bytes but keeps its original replay commitment.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Origin<'a> {
    pub root: &'a str,
    pub sender: &'a str,
    pub recipient: &'a str,
    pub key: &'a str,
    pub digest: &'a str,
}

impl Origin<'_> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Only the committed ID for this precise authority, origin and content may be returned")]
            (out is Some) == (
                self.sender@ == stored.sender@ && self.recipient@ == stored.recipient@
                && self.key@ == stored.key@ && self.root@ == stored.root@
                && self.digest@ == stored.digest@
                && match retained { None => true, Some(bytes) => bytes@ == proposed@ }),
            out is Some ==> out->Some_0 == id,
    ))]
    pub(super) fn recognize<'a>(
        &self,
        proposed: &str,
        stored: &Origin<'_>,
        id: &'a str,
        retained: Option<&str>,
    ) -> Option<&'a str> {
        if self.sender != stored.sender
            || self.recipient != stored.recipient
            || self.key != stored.key
            || self.root != stored.root
            || self.digest != stored.digest
        {
            return None;
        }
        match retained {
            Some(bytes) if bytes != proposed => None,
            _ => Some(id),
        }
    }
}
