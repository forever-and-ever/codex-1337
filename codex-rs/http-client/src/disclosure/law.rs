//! Each credential grants one service. Auxiliary work has no implicit
//! borrowing right.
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
    ClaudeMessages,
    ClaudeBootstrap,
    ChatgptTitle,
    ClaudeTitle,
    ChatgptReview,
    ClaudeReview,
    ChatgptFarmName,
    ClaudeFarmName,
    BackgroundReview,
    ChatgptSearch,
    PluginSync,
    AuxiliaryThread,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Credential {
    Fixture,
    Chatgpt,
    OpenRouter,
    Claude,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(super) enum Envelope {
    Recorder,
    Services {
        chatgpt: bool,
        router: bool,
        claude: bool,
    },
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
        match self {
            Self::Recorder => c is RecorderStream,
            Self::Services { chatgpt, router, claude } =>
                (chatgpt && Credential::Chatgpt.authorizes(c)) ||
                (router && Credential::OpenRouter.authorizes(c)) ||
                (claude && Credential::Claude.authorizes(c)),
        }
    }
}

impl Credential {
    pub(super) closed spec fn authorizes(self, c: Channel) -> bool {
        match self {
            Credential::Fixture => c is RecorderStream,
            Credential::Chatgpt => c is ChatgptStream || c is ChatgptResponses || c is ChatgptBootstrap
                || c is ChatgptReview || c is ChatgptFarmName || c is ChatgptSearch,
            Credential::OpenRouter => c is RouterResponses || c is RouterCatalog,
            Credential::Claude => c is ClaudeMessages || c is ClaudeBootstrap
                || c is ClaudeReview || c is ClaudeFarmName,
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
    Envelope::Recorder
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("The land can reach exactly its enrolled provider classes; no fixture or implicit delegation")]
            forall |c: Channel| #[trigger] out.permits(c) ==
                ((chatgpt && Credential::Chatgpt.authorizes(c)) || (router && Credential::OpenRouter.authorizes(c)) || (claude && Credential::Claude.authorizes(c))),
    ))]
pub(super) fn connected(chatgpt: bool, router: bool, claude: bool) -> Envelope {
    Envelope::Services {
        chatgpt,
        router,
        claude,
    }
}

impl Envelope {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Nested authority is exactly the intersection, hence never wider")]
            forall |c: Channel| #[trigger] out.permits(c) == (self.permits(c) && restriction.permits(c)),
    ))]
    pub(super) fn restrict(self, restriction: Self) -> Self {
        match (self, restriction) {
            (Self::Recorder, Self::Recorder) => Self::Recorder,
            (
                Self::Services {
                    chatgpt,
                    router,
                    claude,
                },
                Self::Services {
                    chatgpt: g,
                    router: r,
                    claude: c,
                },
            ) => connected(chatgpt && g, router && r, claude && c),
            _ => connected(false, false, false),
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Membership depends on the actual recipient, never the model label")]
            out == self.permits(channel),
    ))]
    pub(super) fn admits(self, channel: Channel) -> bool {
        match (self, channel) {
            (Self::Recorder, Channel::RecorderStream) => true,
            (
                Self::Services { chatgpt, .. },
                Channel::ChatgptStream
                | Channel::ChatgptResponses
                | Channel::ChatgptBootstrap
                | Channel::ChatgptReview
                | Channel::ChatgptFarmName
                | Channel::ChatgptSearch,
            ) => chatgpt,
            (Self::Services { router, .. }, Channel::RouterResponses | Channel::RouterCatalog) => {
                router
            }
            (
                Self::Services { claude, .. },
                Channel::ClaudeMessages
                | Channel::ClaudeBootstrap
                | Channel::ClaudeReview
                | Channel::ClaudeFarmName,
            ) => claude,
            _ => false,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("No direct reader after a ChatGPT grant expires in a ChatGPT-capable installation")]
            out == (!self.permits(Channel::ChatgptSearch) &&
                !live.permits(Channel::ChatgptSearch) &&
                ((self.permits(Channel::RouterResponses) && live.permits(Channel::RouterResponses)) ||
                 (self.permits(Channel::ClaudeMessages) && live.permits(Channel::ClaudeMessages)))),
    ))]
    pub(super) fn reader(self, live: Self) -> bool {
        let effective = self.restrict(live);
        !self.admits(Channel::ChatgptSearch)
            && !live.admits(Channel::ChatgptSearch)
            && (effective.admits(Channel::RouterResponses)
                || effective.admits(Channel::ClaudeMessages))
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
            Credential::Chatgpt => connected(true, false, false),
            Credential::OpenRouter => connected(false, true, false),
            Credential::Claude => connected(false, false, true),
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
