//! What each model request admitted, as measured by the server, and the figures a Feed
//! Item's header shows for it.
//!
//! A step's figures are its total, then its split: thought and output from the response's
//! own usage, self from the next request's seal. A header over several steps sums them ×N. A
//! pending step shows only what its response reported; a sealed one adds its own results. An
//! arrival's figure is its sealed share, or a local estimate while that share is unavailable.
//! User input has no arrival item: the feed bills it on the user's own item when it can place
//! it, and on the admitting step otherwise.

use super::text::token_label;
use codex_app_server_protocol::StepAdmissionItem;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_protocol::step_admission::Admission;
use codex_protocol::step_admission::AdmissionPrecision;
use codex_protocol::step_admission::ArrivalKind;
use std::collections::HashMap;

#[derive(Clone, PartialEq)]
struct Bill {
    item: StepAdmissionItem,
    completed_at_ms: Option<i64>,
}

#[derive(Clone, Default)]
pub(super) struct StepBills {
    by_response: HashMap<String, Bill>,
    response_by_call: HashMap<String, String>,
    response_by_message: HashMap<String, String>,
    response_by_preamble: HashMap<String, String>,
    revision: u64,
}

/// What a feed header shows after its title.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Figures {
    /// The admitted total, or what stands in for it: `…` pending, `—` severed.
    pub(super) total: Total,
    /// What a step's total is made of.
    pub(super) split: Option<Split>,
    pub(super) notes: Vec<String>,
}

/// A step's thought, output and own results; a zero has nothing to report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Split {
    pub(super) thought: u64,
    pub(super) output: u64,
    pub(super) own: Own,
}

/// A step's own results, as the next request's seal measured them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Own {
    /// No step has its seal yet.
    Pending,
    /// Every step lost its seal.
    Severed,
    /// What the sealed steps measured: `approximate` when apportioned, `pending` while other
    /// steps still await their seals.
    Measured {
        tokens: u64,
        approximate: bool,
        pending: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Total {
    #[default]
    Unknown,
    Pending,
    Severed,
    Exact(u64),
    Approximate(u64),
}

impl StepBills {
    /// Advances whenever a record changes, so derived presentation can tell it is stale.
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn step(&self, response_id: &str) -> Option<&StepAdmissionItem> {
        Some(&self.by_response.get(response_id)?.item)
    }

    pub(super) fn completed_at_ms(&self, response_id: &str) -> Option<i64> {
        self.by_response.get(response_id)?.completed_at_ms
    }

    pub(super) fn step_of_call(&self, call_id: &str) -> Option<&str> {
        self.response_by_call.get(call_id).map(String::as_str)
    }

    pub(super) fn step_of_message(&self, message_id: &str) -> Option<&str> {
        self.response_by_message.get(message_id).map(String::as_str)
    }

    pub(super) fn preamble_input(&self, preamble_id: &str) -> Option<u64> {
        let response = self.response_by_preamble.get(preamble_id)?;
        Some(self.step(response)?.read_tokens)
    }

    pub(super) fn record(&mut self, timed: ThreadItem) -> bool {
        let ThreadItemPayload::StepAdmission(item) = timed.payload.into_native_item() else {
            return false;
        };
        let bill = Bill {
            item,
            completed_at_ms: timed.completed_at_ms,
        };
        let item = &bill.item;
        let prior = self.by_response.get(&item.response_id);
        if let Some(old) = prior
            && (item.admission == Admission::Pending || old == &bill)
        {
            return false;
        }

        // Sealing normally changes only the counts, not the membership.
        // A correction can withdraw a claim, but not another step's claim.
        let replace = |index: &mut HashMap<String, String>, old: &[String], ids: &[String]| {
            if old == ids {
                return;
            }
            for id in old {
                if index.get(id) == Some(&item.response_id) {
                    index.remove(id);
                }
            }
            for id in ids {
                index.insert(id.clone(), item.response_id.clone());
            }
        };
        replace(
            &mut self.response_by_call,
            prior.map_or(&[], |b| &b.item.call_ids),
            &item.call_ids,
        );
        replace(
            &mut self.response_by_message,
            prior.map_or(&[], |b| &b.item.message_ids),
            &item.message_ids,
        );
        replace(
            &mut self.response_by_preamble,
            prior.map_or(&[], |b| b.item.preamble_id.as_slice()),
            item.preamble_id.as_slice(),
        );
        self.by_response.insert(item.response_id.clone(), bill);
        self.revision += 1;
        true
    }
}

/// The figures of several steps, less the user input the feed billed on users' own items.
pub(super) fn steps_figures(
    steps: &[&StepAdmissionItem],
    placed_users: &dyn Fn(&str) -> usize,
) -> Option<Figures> {
    let mut thinking = 0u64;
    let mut output = 0u64;
    let mut own = 0u64;
    let mut user = 0u64;
    let mut released = 0u64;
    let mut approximate = false;
    let mut unsealed = 0;
    let mut severed = 0;
    for step in steps {
        // The server subtracts only separately reported thinking from output.
        thinking = thinking.checked_add(step.thinking_tokens.unwrap_or(0))?;
        output = output.checked_add(step.output_tokens)?;
        match &step.admission {
            Admission::Pending => unsealed += 1,
            Admission::Severed => severed += 1,
            Admission::Sealed(sealed) => {
                own = own.checked_add(sealed.self_tokens)?;
                user = sealed
                    .arrivals
                    .iter()
                    .filter(|arrival| arrival.kind == ArrivalKind::User)
                    .skip(placed_users(&step.response_id))
                    .try_fold(user, |total, arrival| total.checked_add(arrival.tokens))?;
                released = released.checked_add(sealed.released_tokens)?;
                approximate |= sealed.precision != AdmissionPrecision::Exact;
            }
        }
    }
    let approx = if approximate { "≈" } else { "" };
    let measured = steps.len() - unsealed - severed;
    let own_figure = match (measured, unsealed) {
        (0, 0) => Own::Severed,
        (0, _) => Own::Pending,
        (_, unsealed) => Own::Measured {
            tokens: own,
            approximate,
            pending: unsealed > 0,
        },
    };
    let mut notes = Vec::new();
    if steps.len() > 1 {
        notes.push(format!("×{}", steps.len()));
    }
    // A step's calls fold under its first; say how many when one step made several.
    let calls = steps.iter().map(|step| step.call_ids.len()).sum::<usize>();
    if calls > steps.len() {
        notes.push(format!("{calls} calls"));
    }
    if user > 0 {
        notes.push(format!("user {approx}{}", token_label(user)));
    }
    if released > 0 {
        notes.push(format!("released {}", token_label(released)));
    }
    if severed > 0 {
        notes.push("severed".to_string());
    }
    Some(Figures {
        total: Total::Exact(thinking.checked_add(output)?.checked_add(own)?),
        split: Some(Split {
            thought: thinking,
            output,
            own: own_figure,
        }),
        notes,
    })
}

/// Prefer a sealed provider share, otherwise use the estimate prepared with the cell.
pub(super) fn arrival_figures(
    step: Option<&StepAdmissionItem>,
    id: &str,
    estimated_tokens: Option<u64>,
) -> Figures {
    let estimated = estimated_tokens.map_or(Total::Unknown, Total::Approximate);
    let total = match step.map(|step| &step.admission) {
        Some(Admission::Sealed(sealed)) => sealed
            .arrivals
            .iter()
            .find(|arrival| arrival.id == id)
            .map_or(estimated, |arrival| share(sealed.precision, arrival.tokens)),
        Some(Admission::Severed | Admission::Pending) | None => estimated,
    };
    Figures {
        total,
        ..Figures::default()
    }
}

/// The share of the `ordinal`th user input the step admitted.
pub(super) fn user_figures(step: Option<&StepAdmissionItem>, ordinal: usize) -> Figures {
    let total = match step.map(|step| &step.admission) {
        Some(Admission::Sealed(sealed)) => sealed
            .arrivals
            .iter()
            .filter(|arrival| arrival.kind == ArrivalKind::User)
            .nth(ordinal)
            .map_or(Total::Unknown, |arrival| {
                share(sealed.precision, arrival.tokens)
            }),
        Some(Admission::Severed) => Total::Severed,
        Some(Admission::Pending) => Total::Pending,
        None => Total::Unknown,
    };
    Figures {
        total,
        ..Figures::default()
    }
}

fn share(precision: AdmissionPrecision, tokens: u64) -> Total {
    if precision == AdmissionPrecision::Exact {
        Total::Exact(tokens)
    } else {
        Total::Approximate(tokens)
    }
}
