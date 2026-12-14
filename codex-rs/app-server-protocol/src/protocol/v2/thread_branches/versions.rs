//! The version badge and sibling navigation must address the same occurrence.
#[cfg(not(verus_keep_ghost))]
use crate::JsonSchema;
#[cfg(not(verus_keep_ghost))]
use crate::TS;
#[cfg(not(verus_keep_ghost))]
use serde::Deserialize;
#[cfg(not(verus_keep_ghost))]
use serde::Serialize;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "camelCase"))]
#[cfg_attr(not(verus_keep_ghost), ts(export_to = "v2/"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct ThreadBranchAlternative {
    /// An existing continuation through this version.
    pub leaf_id: String,
    pub turn_id: String,
    pub item_id: String,
}

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "camelCase"))]
#[cfg_attr(not(verus_keep_ghost), ts(export_to = "v2/"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct ThreadBranchSplit {
    /// The prompt occurrence on the displayed path.
    pub turn_id: String,
    pub item_id: String,
    /// In creation order, including the displayed version.
    pub alternatives: Vec<ThreadBranchAlternative>,
}

impl ThreadBranchSplit {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Locate the matching turn and item together")]
            ({
            let a = self.alternatives@;
            let hit = |i:int| a[i].turn_id@ == turn@ && a[i].item_id@ == item@;
            match out {
                Some(i) => i < a.len() && hit(i as int) && forall|j:int| 0 <= j < i ==> !#[trigger] hit(j),
                None => forall|j:int| 0 <= j < a.len() ==> !#[trigger] hit(j),
            }
        }),
    ))]
    pub fn position(&self, turn: &str, item: &str) -> Option<usize> {
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                i <= self.alternatives.len(),
                forall|j:int| 0 <= j < i ==> {
                    let a = #[trigger] self.alternatives@[j];
                    a.turn_id@ != turn@ || a.item_id@ != item@
                },
            decreases self.alternatives.len() - i,
        ))]
        while i < self.alternatives.len() {
            let alternative = &self.alternatives[i];
            if alternative.turn_id.as_str() == turn && alternative.item_id.as_str() == item {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Move between siblings without wrapping")]
            ({
            let dest = index as int + distance;
            out == if 0 <= dest < self.alternatives.len() {
                Some(&self.alternatives@[dest])
            } else { None }
        }),
    ))]
    pub fn relative(&self, index: usize, distance: isize) -> Option<&ThreadBranchAlternative> {
        let dest = index.checked_add_signed(distance)?;
        self.alternatives.get(dest)
    }
}
