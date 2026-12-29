//! A credential grants one service under one set of terms. The installation
//! may narrow this further. Auxiliary work has no implicit borrowing right.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Channel {
    RecorderStream,
    ChatgptStream,
    ChatgptResponses,
    ChatgptBootstrap,
    RouterResponses,
    RouterCatalog,
    ChatgptTitle,
    ClaudeTitle,
    ChatgptReview,
    ClaudeReview,
    ChatgptDelegate,
    PluginSync,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Credential {
    Fixture,
    Chatgpt,
    RouterZdr,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) struct Envelope {
    recorder: bool,
    chatgpt: bool,
    router: bool,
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
            Channel::ChatgptStream | Channel::ChatgptResponses | Channel::ChatgptBootstrap => self.chatgpt,
            Channel::RouterResponses | Channel::RouterCatalog => self.router,
            Channel::ChatgptTitle | Channel::ClaudeTitle | Channel::ChatgptReview | Channel::ClaudeReview | Channel::ChatgptDelegate | Channel::PluginSync => false,
        }
    }
}

impl Credential {
    pub(super) closed spec fn authorizes(self, c: Channel) -> bool {
        match self {
            Credential::Fixture => c is RecorderStream,
            Credential::Chatgpt => c is ChatgptStream || c is ChatgptResponses || c is ChatgptBootstrap,
            Credential::RouterZdr => c is RouterResponses || c is RouterCatalog,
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
        router: false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("The land can reach exactly its enrolled provider classes; no fixture or borrowed auxiliaries")]
            forall |c: Channel| #[trigger] out.permits(c) ==
                ((chatgpt && Credential::Chatgpt.authorizes(c)) || (router && Credential::RouterZdr.authorizes(c))),
    ))]
pub(super) fn connected(chatgpt: bool, router: bool) -> Envelope {
    Envelope {
        recorder: false,
        chatgpt,
        router,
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
            router: self.router && restriction.router,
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
            Channel::ChatgptStream | Channel::ChatgptResponses | Channel::ChatgptBootstrap => {
                self.chatgpt
            }
            Channel::RouterResponses | Channel::RouterCatalog => self.router,
            Channel::ChatgptTitle
            | Channel::ClaudeTitle
            | Channel::ChatgptReview
            | Channel::ClaudeReview
            | Channel::ChatgptDelegate
            | Channel::PluginSync => false,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Both installation and credential must authorize the exact operation and payload")]
            (out is Some) == (self.permits(channel) && credential.authorizes(channel)),
            out is Some ==> out->Some_0.binding() == (channel, payload),
    ))]
    pub(super) fn prepare<T>(
        self,
        channel: Channel,
        credential: Credential,
        payload: T,
    ) -> Option<Attempt<T>> {
        let scope = match credential {
            Credential::Fixture => offline(),
            Credential::Chatgpt => connected(true, false),
            Credential::RouterZdr => connected(false, true),
        };
        if self.restrict(scope).admits(channel) {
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
