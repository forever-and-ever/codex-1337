//! Between two barriers the only dependency is the last barrier. At the next
//! barrier, transfer the entire open stage, including that predecessor.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Stage<R> {
    gate: Option<R>,
    pending: Vec<R>,
}

impl<R> Default for Stage<R> {
    fn default() -> Self {
        empty()
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Dependencies<'a, R> {
    Parallel(Option<&'a R>),
    Barrier(Option<R>, Vec<R>),
}

#[cfg(verus_keep_ghost)]
verus! {
// The suffix after the most recent fence is the entire open obligation set.
// The fence's own dependency set accounts for the prefix before that suffix.
pub(super) open spec fn covers<R>(history: Seq<(bool,R)>, start:int, state:(Option<R>,Seq<R>)) -> bool {
    &&& 0 <= start <= history.len()
    &&& if start == 0 { state.0 is None }
        else { history[start-1].0 && state.0 == Some(history[start-1].1) }
    &&& state.1.len() + start == history.len()
    &&& forall|i:int| 0 <= i < state.1.len() ==> history[start+i] == (false, #[trigger] state.1[i])
}
impl<R> Stage<R> {
    pub(super) closed spec fn frontier(&self) -> (Option<R>, Seq<R>) {
        (self.gate, self.pending@)
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Cover the empty response history")]
        covers(Seq::empty(),0,out.frontier()),
))]
fn empty<R>() -> Stage<R> {
    Stage {
        gate: None,
        pending: Vec::new(),
    }
}

impl<R> Stage<R> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
        #![verifier::proof_note("Cover the extended response history")]
        forall|h:Seq<(bool,R)>,s:int| #[trigger] covers(h,s,old(self).frontier()) ==>
            covers(h.push((barrier,receipt)),if barrier {h.len() as int + 1} else {s},final(self).frontier()),
        ({
            let (prev, open) = old(self).frontier();
            if barrier {
                &&& final(self).frontier() == (Some(receipt), Seq::empty())
                &&& match out {
                    Dependencies::Barrier(g,p) => g == prev && p@ == open,
                    _ => false,
                }
            } else {
                &&& final(self).frontier() == (prev, open.push(receipt))
                &&& match out {
                    Dependencies::Parallel(g) => g == match prev { Some(r) => Some(&r), None => None },
                    _ => false,
                }
            }
        }),
    ))]
    pub(super) fn register(&mut self, barrier: bool, receipt: R) -> Dependencies<'_, R> {
        if barrier {
            let mut gate = Some(receipt);
            let mut pending = Vec::new();
            std::mem::swap(&mut self.gate, &mut gate);
            std::mem::swap(&mut self.pending, &mut pending);
            Dependencies::Barrier(gate, pending)
        } else {
            self.pending.push(receipt);
            Dependencies::Parallel(self.gate.as_ref())
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Work {
    Foreground(usize),
    Failed,
    Detached,
}

impl Default for Work {
    fn default() -> Self {
        Self::Foreground(0)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Event {
    Join,
    Returned,
    Failed,
    Detached,
}

impl Work {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("Detached work cannot regain the foreground")]
            !((*old(self)) is Foreground) ==> !((*final(self)) is Foreground),
            *final(self) == match (event,*old(self)) {
                (Event::Detached, _) | (_, Work::Detached) => Work::Detached,
                (_, Work::Failed) | (Event::Failed, _) => Work::Failed,
                (Event::Join, Work::Foreground(n)) => if n < usize::MAX {Work::Foreground((n+1) as usize)} else {Work::Failed},
                (Event::Returned, Work::Foreground(n)) => if n > 0 {Work::Foreground((n-1) as usize)} else {Work::Failed},
            },
    ))]
    pub(super) fn apply(&mut self, event: Event) {
        *self = match (event, &*self) {
            (Event::Detached, _) | (_, Self::Detached) => Self::Detached,
            (Event::Join, Self::Foreground(n)) if *n < usize::MAX => Self::Foreground(*n + 1),
            (Event::Returned, Self::Foreground(n)) if *n > 0 => Self::Foreground(*n - 1),
            _ => Self::Failed,
        };
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Success requires all foreground work to finish")]
            (out is Ok) == (success && *old(self) == Work::Foreground(0)),
            (*final(self) == Work::Foreground(0)) == (out is Ok),
    ))]
    pub(super) fn finish(&mut self, success: bool) -> Result<(), &'static str> {
        if !success {
            self.apply(Event::Failed);
        }
        match self {
            Self::Foreground(0) => Ok(()),
            Self::Foreground(_) => Err("nested work was not awaited"),
            Self::Failed => Err("a prerequisite failed"),
            Self::Detached => Err("background or yielded work is not a foreground prerequisite"),
        }
    }
}
