//! The lane owns its worker. Dispatch order is distinct from connection
//! epoch (reply routing) and generation (which navigation is still wanted).
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Phase<H> {
    Queued,
    Running(H),
    Uncertain,
    Applying { followups: usize },
}

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Fence {
    Independent,
    Control {
        earlier_start: bool,
    },
    Thread {
        barrier: Option<u64>,
        predecessor: bool,
    },
    Navigation {
        barrier: Option<u64>,
        predecessor: bool,
    },
    Connection {
        navigation: bool,
        work: bool,
    },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Retirement<H, I> {
    Unsent,
    InFlight(H, I),
    Sent(I),
}

impl<H> Phase<H> {
    /// An admission transferred from navigation can be older than already
    /// dispatched work. Never let a configuration change overtake that work.
    #[cfg_attr(verus_keep_ghost, verus_spec(block =>
        ensures
            #![verifier::proof_note("Only later queued work can yield to the barrier")]
            !block == ((*self) is Queued && order >= barrier),
    ))]
    pub(super) fn blocks_barrier(&self, order: u64, barrier: u64) -> bool {
        order < barrier || !matches!(self, Self::Queued)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Admit only queued work past its dependencies")]
            ok == ((*self) is Queued && match fence {
            Fence::Independent => true,
            Fence::Control {earlier_start} => !earlier_start,
            Fence::Thread{barrier,predecessor} => !predecessor && (barrier is None || order < barrier->Some_0),
            Fence::Navigation{barrier,predecessor} => !predecessor && (barrier is None || order <= barrier->Some_0),
            Fence::Connection{navigation,work} => !navigation && !work,
        }),
    ))]
    pub(super) fn eligible(&self, order: u64, fence: Fence) -> bool {
        if !matches!(self, Self::Queued) {
            return false;
        }
        match fence {
            Fence::Independent => true,
            Fence::Control { earlier_start } => !earlier_start,
            Fence::Thread {
                barrier,
                predecessor,
            } => {
                !predecessor
                    && match barrier {
                        Some(b) => order < b,
                        None => true,
                    }
            }
            Fence::Navigation {
                barrier,
                predecessor,
            } => {
                !predecessor
                    && match barrier {
                        Some(b) => order <= b,
                        None => true,
                    }
            }
            Fence::Connection { navigation, work } => !(navigation || work),
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(keep =>
        ensures
            #![verifier::proof_note("Retain dispatched mutations")]
            keep == (!read_only && !((*self) is Queued)),
    ))]
    pub(super) fn needs_owner(&self, read_only: bool) -> bool {
        !matches!(self, Self::Queued) && !read_only
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(effect =>
        ensures
            #![verifier::proof_note("Only queued work is known unsent")]
            (effect is Unsent) == (self is Queued),
            (effect == Retirement::Sent(identity)) == (self is Uncertain || self is Applying),
            match self { Phase::Running(handle) => effect == Retirement::InFlight(handle,identity), _ => true },
    ))]
    pub(super) fn retire<I>(self, identity: I) -> Retirement<H, I> {
        match self {
            Self::Queued => Retirement::Unsent,
            Self::Running(handle) => Retirement::InFlight(handle, identity),
            Self::Uncertain | Self::Applying { .. } => Retirement::Sent(identity),
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Effect {
    Read,
    Control,
    Mutation,
    Reply,
}

#[derive(PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Failure {
    Advance,
    FenceAndRecover,
    FenceReplies,
}

impl Effect {
    // A rejected write did not land. Lack of a receipt is not rejection.
    #[cfg_attr(verus_keep_ghost, verus_spec(next =>
        ensures
            #![verifier::proof_note("Advance only when the effect is known or independent")]
            (next is Advance) == (rejected || self is Read || self is Control),
            (next is FenceAndRecover) == (!rejected && self is Mutation),
            (next is FenceReplies) == (!rejected && self is Reply),
    ))]
    pub(super) fn failed(self, rejected: bool) -> Failure {
        match self {
            _ if rejected => Failure::Advance,
            Self::Read | Self::Control => Failure::Advance,
            Self::Mutation => Failure::FenceAndRecover,
            Self::Reply => Failure::FenceReplies,
        }
    }
}

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Ticket {
    pub(super) id: u128,
    pub(super) epoch: u64,
    pub(super) generation: u64,
}

impl Ticket {
    #[cfg_attr(verus_keep_ghost, verus_spec(current =>
        ensures
            #![verifier::proof_note("Accept only a current ticket on the live connection")]
            current == (self == receipt && receipt.epoch == live),
    ))]
    pub(super) fn accepts(self, receipt: Self, live: u64) -> bool {
        self.id == receipt.id
            && self.epoch == receipt.epoch
            && self.generation == receipt.generation
            && self.epoch == live
    }
}

// The cancellation snapshot owns the original text, not a second copy.
// It precedes every append to that text, even if cancellation arrived later.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Relation {
    pub(super) same_id: bool,
    pub(super) appends_to: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
#[verifier::prophetic]
pub(super) open spec fn relation<D,F:Fn(&D,&D)->Relation>(f:F,x:D,y:D) -> Relation {
    choose|r:Relation| f.ensures((&x,&y),r)
}
#[verifier::prophetic]
pub(super) open spec fn stable<D,F:Fn(&D,&D)->Relation>(f:F,x:D,y:D) -> bool {
    &&& f.requires((&x,&y))
    &&& f.ensures((&x,&y),relation(f,x,y))
    &&& forall|r:Relation| f.ensures((&x,&y),r) ==> relation(f,x,y) == r
}
#[verifier::prophetic]
pub(super) open spec fn slot<D,F:Fn(&D,&D)->Relation>(f:F,s:Seq<D>,d:D,p:int) -> bool {
    &&& 0 <= p <= s.len()
    &&& forall|j:int| 0 <= j < p ==> !relation(f,#[trigger] s[j],d).appends_to
    &&& p < s.len() ==> relation(f,s[p],d).appends_to
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires forall|j:int| 0 <= j < old(kept).len() ==> stable(relates,#[trigger] old(kept)@[j],draft),
    ensures
        #![verifier::proof_note("Recover once before dependent appends")]
        if cancel && exists|j:int| 0 <= j < old(kept).len() && relation(relates,#[trigger] old(kept)@[j],draft).same_id {
            final(kept)@ == old(kept)@
        } else {
            exists|p:int| #[trigger] slot(relates,old(kept)@,draft,p) && final(kept)@ == old(kept)@.insert(p,draft)
        },
))]
pub(super) fn recover<D, F: Fn(&D, &D) -> Relation>(
    kept: &mut Vec<D>,
    draft: D,
    cancel: bool,
    relates: F,
) {
    let mut pos = kept.len();
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            kept@ == old(kept)@, i <= kept.len(), pos == kept.len() || pos < i,
            forall|j:int| 0 <= j < kept.len() ==> stable(relates,#[trigger] kept@[j],draft),
            forall|j:int| 0 <= j < i && j < pos ==> !relation(relates,#[trigger] kept@[j],draft).appends_to,
            pos < kept.len() ==> relation(relates,kept@[pos as int],draft).appends_to,
            cancel ==> forall|j:int| 0 <= j < i ==> !relation(relates,#[trigger] kept@[j],draft).same_id,
        decreases kept.len()-i,
    ))]
    while i < kept.len() && (cancel || pos == kept.len()) {
        let r = relates(&kept[i], &draft);
        if cancel && r.same_id {
            return;
        }
        if r.appends_to && pos == kept.len() {
            pos = i;
        }
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(slot(relates,kept@,draft,pos as int)); }
    kept.insert(pos, draft);
}

// Thread IDs are scoped to the backend whose mailbox is being retired.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Destination<D> {
    Editor(D),
    Park { thread: u128, draft: D },
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("No recovery into another thread's editor")]
        out == if visible == Some(owner) { Destination::Editor(draft) }
               else { Destination::Park {thread: owner, draft} },
))]
pub(super) fn destination<D>(owner: u128, visible: Option<u128>, draft: D) -> Destination<D> {
    match visible {
        Some(id) if id == owner => Destination::Editor(draft),
        _ => Destination::Park {
            thread: owner,
            draft,
        },
    }
}
