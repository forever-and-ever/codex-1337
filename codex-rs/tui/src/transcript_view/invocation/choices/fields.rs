//! Visibility and format have independent last writers. Remapping an item
//! combines their histories, not whole panels.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

type Write<T> = Option<(u64, T)>;

#[cfg(verus_keep_ghost)]
verus! {
pub(super) open spec fn winner<T>(a: Write<T>, b: Write<T>) -> Write<T> {
    if a is None { b } else if b is None || (a->Some_0).0 > (b->Some_0).0 { a } else { b }
}
pub(super) open spec fn read<T>(a: Write<T>, initial: T) -> T {
    if a is Some { (a->Some_0).1 } else { initial }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures out == winner(left, right),
))]
fn latest<T: Copy>(left: Write<T>, right: Write<T>) -> Write<T> {
    match (left, right) {
        (Some((a, _)), Some((b, _))) if a > b => left,
        (_, Some(_)) => right,
        _ => left,
    }
}

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Fields<M: Copy> {
    pub(super) visible: Write<bool>,
    pub(super) mode: Write<M>,
}

impl<M: Copy> Default for Fields<M> {
    fn default() -> Self {
        Self {
            visible: None,
            mode: None,
        }
    }
}

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Gesture<M> {
    GroupToggle(bool),
    CallToggle(bool, M),
    Format(M),
}

impl<M: Copy> Fields<M> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Take the latest visibility revision")]
            out.visible == winner(self.visible, other.visible),
            out.mode == winner(self.mode, other.mode),
    ))]
    pub(super) fn merge(self, other: Self) -> Self {
        Self {
            visible: latest(self.visible, other.visible),
            mode: latest(self.mode, other.mode),
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Prefer the winning revision over default visibility")]
            out.0 == read(winner(self.visible, group.visible), visible),
            out.1 == read(winner(self.mode, group.mode), mode),
    ))]
    pub(super) fn resolve(self, group: Self, visible: bool, mode: M) -> (bool, M) {
        let merged = self.merge(group);
        (
            match merged.visible {
                Some((_, v)) => v,
                None => visible,
            },
            match merged.mode {
                Some((_, m)) => m,
                None => mode,
            },
        )
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures
            #![verifier::proof_note("A group toggle preserves formatting")]
            match action {
                Gesture::GroupToggle(v) => final(self).visible == Some((revision,v)) && final(self).mode == old(self).mode,
                Gesture::CallToggle(v,m) => final(self).visible == Some((revision,v)) && final(self).mode == Some((revision,m)),
                Gesture::Format(m) => final(self).visible == Some((revision,true)) && final(self).mode == Some((revision,m)),
            },
    ))]
    pub(super) fn write(&mut self, revision: u64, action: Gesture<M>) {
        let (visible, mode) = match action {
            Gesture::GroupToggle(v) => (v, None),
            Gesture::CallToggle(v, m) => (v, Some(m)),
            Gesture::Format(m) => (true, Some(m)),
        };
        self.visible = Some((revision, visible));
        if let Some(m) = mode {
            self.mode = Some((revision, m));
        }
    }
}
