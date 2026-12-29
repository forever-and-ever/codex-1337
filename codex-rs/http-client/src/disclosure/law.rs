//! A channel names both the recipient and the operation. There is no
//! catch-all channel: an adapter that cannot classify a request must refuse it.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Channel {
    RecorderStream,
    ChatgptTitle,
    ClaudeTitle,
    ChatgptReview,
    ClaudeReview,
    ChatgptDelegate,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) struct Envelope {
    recorder: bool,
    chatgpt: bool,
    claude: bool,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Attempt<T> {
    channel: Channel,
    payload: T,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Envelope {
    pub(super) closed spec fn permits(self, c: Channel) -> bool {
        match c {
            Channel::RecorderStream => self.recorder,
            Channel::ChatgptTitle | Channel::ChatgptReview | Channel::ChatgptDelegate => self.chatgpt,
            Channel::ClaudeTitle | Channel::ClaudeReview => self.claude,
        }
    }
}

impl<T> Attempt<T> {
    pub(super) closed spec fn binding(self) -> (Channel, T) {
        (self.channel, self.payload)
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("The offline role admits the recorder and no other channel, including future auxiliaries")]
            forall |c: Channel| #[trigger] out.permits(c) == (c is RecorderStream),
    ))]
pub(super) fn offline() -> Envelope {
    Envelope {
        recorder: true,
        chatgpt: false,
        claude: false,
    }
}

impl Envelope {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Nested authority is exactly the intersection, hence never wider")]
            forall |c: Channel| #[trigger] out.permits(c) == (self.permits(c) && restriction.permits(c)),
    ))]
    pub(super) fn restrict(self, restriction: Self) -> Self {
        Self {
            recorder: self.recorder && restriction.recorder,
            chatgpt: self.chatgpt && restriction.chatgpt,
            claude: self.claude && restriction.claude,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Membership depends on the actual recipient, never the model label")]
            out == self.permits(channel),
    ))]
    pub(super) fn admits(self, channel: Channel) -> bool {
        match channel {
            Channel::RecorderStream => self.recorder,
            Channel::ChatgptTitle | Channel::ChatgptReview | Channel::ChatgptDelegate => {
                self.chatgpt
            }
            Channel::ClaudeTitle | Channel::ClaudeReview => self.claude,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("The issued attempt owns the original operation and exact input")]
            (out is Some) == self.permits(channel),
            out is Some ==> out->Some_0.binding() == (channel, payload),
    ))]
    pub(super) fn prepare<T>(self, channel: Channel, payload: T) -> Option<Attempt<T>> {
        if self.admits(channel) {
            Some(Attempt { channel, payload })
        } else {
            None
        }
    }
}

impl<T> Attempt<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("One commitment, no change of route or operation, no stale authority")]
            out == if current && now.permits(actual) && actual == self.binding().0 {
                Some(self.binding().1)
            } else {
                None
            },
    ))]
    pub(super) fn commit(self, now: Envelope, actual: Channel, current: bool) -> Option<T> {
        if current && actual as u8 == self.channel as u8 && now.admits(actual) {
            Some(self.payload)
        } else {
            None
        }
    }
}
