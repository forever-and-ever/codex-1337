//! One Plan reply covers one tool call, even when several calls share the editor.
//! Borrow the questions in display order; never rebuild a title or an answer.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Member<Q, S, D> {
    pub(super) message_id: String,
    pub(super) question_id: String,
    pub(super) question: Q,
    pub(super) options_state: S,
    pub(super) draft: D,
    #[cfg_attr(
        not(verus_keep_ghost),
        serde(default, skip_serializing_if = "BankAnswer::individual")
    )]
    pub(super) bank: BankAnswer,
}

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum BankAnswer {
    #[cfg_attr(not(verus_keep_ghost), default)]
    Individual,
    Pending,
    Held {
        text: String,
        queued: bool,
    },
}

impl BankAnswer {
    #[cfg_attr(verus_keep_ghost, verus_spec(out => ensures out == ((*self) is Individual)))]
    pub(super) fn individual(&self) -> bool {
        matches!(self, Self::Individual)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) enum Step<'a, Q, S, D> {
    Hold(usize),
    Complete {
        answers: Vec<(&'a Member<Q, S, D>, &'a str)>,
        queued: bool,
    },
}

#[cfg(verus_keep_ghost)]
verus! {
impl<Q,S,D> Member<Q,S,D> {
    pub(super) open spec fn waiting(q:Seq<Self>, current:int, j:int) -> bool {
        &&& 0 <= current < q.len()
        &&& 0 <= j < q.len()
        &&& j != current
        &&& q[j].message_id@ == q[current].message_id@
        &&& q[j].bank is Pending
    }

    // The reply is the ordered projection onto the current call, with the
    // editor's current answer (or skip) in place of any previously held text.
    pub(super) open spec fn reply(q:Seq<Self>, current:int, answer:Option<&str>, n:int)
        -> Seq<(Self,Seq<char>)>
        decreases n
    {
        if n <= 0 { Seq::empty() } else {
            let prev = Self::reply(q,current,answer,n-1);
            let m = q[n-1];
            if n-1 == current {
                if answer is Some { prev.push((m,answer->Some_0@)) } else { prev }
            } else {
                match m.bank {
                    BankAnswer::Held {text,..} if m.message_id@ == q[current].message_id@ => prev.push((m,text@)),
                    _ => prev,
                }
            }
        }
    }

    pub(super) open spec fn queued_at(q:Seq<Self>, current:int, j:int) -> bool {
        &&& 0 <= j < q.len()
        &&& j != current
        &&& q[j].message_id@ == q[current].message_id@
        &&& match q[j].bank { BankAnswer::Held {queued,..} => queued, _ => false }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<Q, S, D> Member<Q, S, D> {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Advance to the first unanswered sibling of this question, if one exists")]
            match out {
                Some(i) => Self::waiting(q@,current as int,i as int)
                    && forall|j:int| 0 <= j < i ==> !(#[trigger] Self::waiting(q@,current as int,j)),
                None => forall|j:int| 0 <= j < q.len() ==> !(#[trigger] Self::waiting(q@,current as int,j)),
            },
    ))]
    pub(super) fn next(q: &[Self], current: usize) -> Option<usize> {
        if current >= q.len() {
            return None;
        }
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                current < q.len(), i <= q.len(),
                forall|j:int| 0 <= j < i ==> !(#[trigger] Self::waiting(q@,current as int,j)),
            decreases q.len() - i,
        ))]
        while i < q.len() {
            if i != current
                && q[i].message_id.as_str() == q[current].message_id.as_str()
                && matches!(q[i].bank, BankAnswer::Pending)
            {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("No partial bank: wait for siblings, or emit exactly the answers of this call in order")]
            match out {
                None => current >= q.len(),
                Some(Step::Hold(i)) => Self::waiting(q@,current as int,i as int),
                Some(Step::Complete{answers, queued}) => {
                    &&& current < q.len()
                    &&& forall|j:int| 0 <= j < q.len() ==> !(#[trigger] Self::waiting(q@,current as int,j))
                    &&& answers@.map_values(|a:(&Self,&str)| (*a.0,a.1@)) == Self::reply(q@,current as int,answer,q.len() as int)
                    &&& queued == (queue || exists|j:int| 0 <= j < q.len() && #[trigger] Self::queued_at(q@,current as int,j))
                }
            },
    ))]
    pub(super) fn step<'a>(
        q: &'a [Self],
        current: usize,
        answer: Option<&'a str>,
        queue: bool,
    ) -> Option<Step<'a, Q, S, D>> {
        if current >= q.len() {
            return None;
        }
        if let Some(i) = Self::next(q, current) {
            return Some(Step::Hold(i));
        }
        let mut answers = Vec::new();
        let mut queued = queue;
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                current < q.len(), i <= q.len(),
                answers@.map_values(|a:(&Self,&str)| (*a.0,a.1@)) == Self::reply(q@,current as int,answer,i as int),
                queued == (queue || exists|j:int| 0 <= j < i && #[trigger] Self::queued_at(q@,current as int,j)),
            decreases q.len() - i,
        ))]
        while i < q.len() {
            let member = &q[i];
            #[cfg(verus_keep_ghost)]
            proof! {
                assert((exists|j:int| 0 <= j <= i && #[trigger] Self::queued_at(q@,current as int,j))
                    == ((exists|j:int| 0 <= j < i && #[trigger] Self::queued_at(q@,current as int,j))
                        || Self::queued_at(q@,current as int,i as int)));
            }
            match &member.bank {
                _ if i == current => {
                    if let Some(text) = answer {
                        answers.push((member, text));
                    }
                }
                BankAnswer::Held { text, queued: held }
                    if member.message_id.as_str() == q[current].message_id.as_str() =>
                {
                    queued |= *held;
                    answers.push((member, text.as_str()));
                }
                _ => {}
            }
            i += 1;
        }
        Some(Step::Complete { answers, queued })
    }
}
