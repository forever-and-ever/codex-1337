//! Keep the dispatch address, pending payload and its delivery evidence together.
//! The UI owns the payload types. Recovery moves them without rebuilding attachments.

use std::collections::VecDeque;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Default,
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        serde::Serialize,
        serde::Deserialize
    )
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Dispatch<T> {
    #[cfg_attr(not(verus_keep_ghost), default)]
    Frontend,
    Thread(T),
    Prepared,
}

impl<T> Dispatch<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok => ensures ok == ((*self) is Frontend)))]
    pub(super) fn is_frontend(&self) -> bool {
        matches!(self, Self::Frontend)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Only unbound dispatch can acquire a destination")]
            out == match (self,thread_id) {
                (Dispatch::Frontend, Some(id)) => Dispatch::Thread(id),
                _ => self,
            },
    ))]
    pub(super) fn capture(self, thread_id: Option<T>) -> Self {
        match (self, thread_id) {
            (Self::Frontend, Some(thread_id)) => Self::Thread(thread_id),
            (bound, _) => bound,
        }
    }
}

/// Whether a recovered message can be submitted without risking a duplicate.
#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum MessageDelivery {
    #[cfg_attr(not(verus_keep_ghost), default)]
    Unsent,
    Unconfirmed(Option<String>),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Recovery {
    Unrelated,
    WithdrawEcho,
    KeepReceipt,
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Only a matching provisional echo yields to a recovered draft")]
        (out is Unrelated) == !(shown is Some && shown->Some_0@ == id@),
        (out is WithdrawEcho) == (shown is Some && shown->Some_0@ == id@ && !confirmed),
        (out is KeepReceipt) == (shown is Some && shown->Some_0@ == id@ && confirmed),
))]
pub(crate) fn reconcile(id: &str, shown: Option<&str>, confirmed: bool) -> Recovery {
    match shown {
        Some(other) if other == id => {
            if confirmed {
                Recovery::KeepReceipt
            } else {
                Recovery::WithdrawEcho
            }
        }
        _ => Recovery::Unrelated,
    }
}

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Queued<M, I, A, S, T, H> {
    pub(super) user_message: M,
    pub(super) prepared_images: Option<Vec<I>>,
    pub(super) action: A,
    #[cfg_attr(not(verus_keep_ghost), serde(default))]
    pub(super) delivery: MessageDelivery,
    pub(super) pending_pastes: Vec<(String, String)>,
    pub(super) source: S,
    #[cfg_attr(
        not(verus_keep_ghost),
        serde(default, skip_serializing_if = "Dispatch::is_frontend")
    )]
    pub(super) dispatch: Dispatch<T>,
    pub(super) history_record: H,
}

#[cfg(verus_keep_ghost)]
verus! {
impl<M,I,A,S,T,H> Queued<M,I,A,S,T,H> {
    pub(super) open spec fn recovered(self, id:String, uncertain:Option<&str>) -> Self {
        Self { delivery: if uncertain is Some && uncertain->Some_0@ == id@ {
            MessageDelivery::Unconfirmed(Some(id))
        } else { MessageDelivery::Unsent }, ..self }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<M, I, A, S, T, H> Queued<M, I, A, S, T, H> {
    #[cfg_attr(verus_keep_ghost, verus_spec(blocked =>
        ensures
            #![verifier::proof_note("No automatic submission past a recovery or an unknown send")]
            blocked == (recovered || exists|j:int| 0 <= j < queue.len() && (#[trigger] queue@[j]).delivery is Unconfirmed),
    ))]
    pub(super) fn blocks_autosend(queue: &VecDeque<Self>, recovered: bool) -> bool {
        if recovered {
            return true;
        }
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                i <= queue.len(),
                forall|j:int| 0 <= j < i ==> (#[trigger] queue@[j]).delivery is Unsent,
            decreases queue.len() - i,
        ))]
        while i < queue.len() {
            if matches!(queue[i].delivery, MessageDelivery::Unconfirmed(_)) {
                return true;
            }
            i += 1;
        }
        false
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("Prepend the exact recovered batch in lane order; keep uncertainty by identity")]
            final(queue)@ == batch@.map_values(|d:(String,Self)| d.1.recovered(d.0,uncertain)) + old(queue)@,
    ))]
    pub(super) fn prepend(
        queue: &mut VecDeque<Self>,
        batch: Vec<(String, Self)>,
        uncertain: Option<&str>,
    ) {
        let mut drafts = batch;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                drafts@.map_values(|d:(String,Self)| d.1.recovered(d.0,uncertain)) + queue@
                    == batch@.map_values(|d:(String,Self)| d.1.recovered(d.0,uncertain)) + old(queue)@,
            decreases drafts.len(),
        ))]
        loop {
            let Some((id, mut message)) = drafts.pop() else {
                #[cfg(verus_keep_ghost)]
                proof! {
                    assert(queue@ =~= batch@.map_values(|d:(String,Self)| d.1.recovered(d.0,uncertain)) + old(queue)@);
                }
                return;
            };
            message.delivery = match uncertain {
                Some(pending) if pending == id.as_str() => MessageDelivery::Unconfirmed(Some(id)),
                _ => MessageDelivery::Unsent,
            };
            queue.push_front(message);
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(found =>
        ensures
            #![verifier::proof_note("Only a matching receipt discharges an unknown send")]
            found == match self.delivery {
                MessageDelivery::Unconfirmed(Some(id)) => exists|i:int| 0 <= i < receipts.len() && (#[trigger] receipts@[i])@ == id@,
                _ => false,
            },
    ))]
    pub(super) fn confirmed(&self, receipts: &[String]) -> bool {
        let MessageDelivery::Unconfirmed(Some(id)) = &self.delivery else {
            return false;
        };
        receipts.contains(id)
    }
}
