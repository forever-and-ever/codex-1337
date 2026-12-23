//! The bill of each main-model request and what its step admitted into the context.
//!
//! A completed response leaves its step pending. The next completed request seals it: that
//! request's provider-reported input, less the marked request's input and the marked
//! response's re-sent output, is what the step's results and the arrivals after them added.
//! Membership is exact, the items between the two prompts. Local o200k counts only split the
//! delta among several shares, and run off the completion path.
//!
//! The mark lives in this process. A step an earlier process left pending can only be severed:
//! its request's prompt is gone.

use std::sync::Arc;
use std::sync::OnceLock;

use codex_history::RolloutItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::step_admission::Admission;
use codex_protocol::step_admission::AdmissionPrecision;
use codex_protocol::step_admission::Arrival;
use codex_protocol::step_admission::ArrivalItem;
use codex_protocol::step_admission::ArrivalKind;
use codex_protocol::step_admission::SealedAdmission;
use codex_protocol::step_admission::StepAdmissionItem;
use codex_utils_output_truncation::count_o200k_arrival;
use codex_utils_output_truncation::count_o200k_text;

use super::Session;
use super::TurnContext;
use super::context_feed::MessageOwner;
use super::context_feed::Projection;
use super::context_feed::Submission;
use super::context_feed::output_text;
use super::context_feed::readable;
use super::preamble::context_label;
use super::step_context::StepContext;
use crate::client_common::Prompt;
use codex_context_fragments::ContextualUserFragment as _;
use codex_context_fragments::SIDE_BOUNDARY_TITLE;
use codex_context_fragments::SideConversationPolicy;
use codex_protocol::models::NativeCompaction;
use codex_protocol::step_admission::ArrivalSource;

/// The latest completed request, awaiting the next request's input to seal its step.
pub(crate) struct StepMark {
    item: StepAdmissionItem,
    turn_id: String,
    basis: StepBasis,
}

enum StepBasis {
    Measured(Baseline),
    Replayed,
}

use allocation::Baseline;

impl StepMark {
    pub(super) fn orphaned(
        rollout: &[RolloutItem],
        thread_id: codex_protocol::ThreadId,
    ) -> Option<Self> {
        let mut orphan: Option<Self> = None;
        for entry in rollout {
            let RolloutItem::EventMsg {
                event: EventMsg::ItemCompleted(completed),
                ..
            } = entry
            else {
                continue;
            };
            if completed.thread_id == thread_id
                && let TurnItem::StepAdmission(item) = &completed.item
            {
                if item.admission == Admission::Pending {
                    orphan = Some(Self {
                        item: item.clone(),
                        turn_id: completed.turn_id.clone(),
                        basis: StepBasis::Replayed,
                    });
                } else if orphan.as_ref().is_some_and(|mark| mark.item.id == item.id) {
                    orphan = None;
                }
            }
        }
        orphan
    }
}

/// The items a step admitted, before the delta is split among them.
#[derive(Debug)]
struct Admitted {
    results: Option<Vec<String>>,
    prompts: Vec<(usize, Option<codex_protocol::ResponseItemId>)>,
    arrivals: Vec<Incoming>,
}

/// Text-only admission evidence; request attachments are released before streaming.
pub(super) struct PreparedStepAdmission {
    prompt_len: usize,
    preamble_id: OnceLock<String>,
    previous: Option<allocation::Capture<Admitted>>,
}

/// The calls and assistant messages one response produced, observed as its items complete.
#[derive(Debug, Default)]
pub(super) struct ResponseMembers {
    calls: Vec<String>,
    messages: Vec<String>,
}

impl ResponseMembers {
    pub(super) fn observe(&mut self, item: &ResponseItem) {
        match item {
            ResponseItem::FunctionCall { call_id, .. }
            | ResponseItem::CustomToolCall { call_id, .. } => self.calls.push(call_id.clone()),
            ResponseItem::LocalShellCall { call_id, .. }
            | ResponseItem::ToolSearchCall { call_id, .. } => {
                self.calls.extend(call_id.iter().cloned());
            }
            ResponseItem::Message {
                role, id: Some(id), ..
            } if role == "assistant" => self.messages.push(id.to_string()),
            _ => {}
        }
    }
}

#[derive(Debug)]
struct Incoming {
    kind: ArrivalKind,
    source_index: usize,
    source: ArrivalSource,
    label: String,
}

mod allocation;

impl Session {
    pub(super) async fn prepare_step_admission(
        &self,
        step_context: &StepContext,
        prompt: &Prompt,
    ) -> PreparedStepAdmission {
        let previous = {
            let state = self.state.lock().await;
            state.step_mark.as_ref().and_then(|mark| match &mark.basis {
                StepBasis::Measured(baseline)
                    if baseline.extended_by(
                        prompt.input.len(),
                        &step_context.settings.model_info.slug,
                        state.history.history_version(),
                    ) =>
                {
                    Some((mark.item.response_id.clone(), baseline.prompt_len))
                }
                StepBasis::Measured(_) | StepBasis::Replayed => None,
            })
        };
        PreparedStepAdmission {
            prompt_len: prompt.input.len(),
            preamble_id: OnceLock::new(),
            previous: previous.map(|(response_id, start)| allocation::Capture {
                response_id,
                admitted: admit(
                    &prompt.input[start..],
                    &mut self.transcript.projection(),
                    Purpose::Billing,
                ),
            }),
        }
    }

    /// Leaves this response's step pending and seals the previous step with this request's
    /// input. The previous step is severed when the context was rewritten, the model changed
    /// or this request reported no usage.
    pub(super) async fn record_step_admission(
        self: &Arc<Self>,
        step_context: &StepContext,
        prompt: PreparedStepAdmission,
        response_id: &str,
        members: ResponseMembers,
        usage: Option<&TokenUsage>,
        reported_reasoning_tokens: Option<u64>,
    ) {
        let turn_context = &step_context.turn;
        let model = step_context.settings.model_info.slug.as_str();
        let read_tokens = usage.map(|usage| u64::try_from(usage.input_tokens).unwrap_or(0));
        let (previous, pending, history_version) = {
            let mut state = self.state.lock().await;
            let history_version = state.history.history_version();
            let mark = usage.zip(read_tokens).map(|(usage, read_tokens)| {
                let output_tokens = u64::try_from(usage.output_tokens).unwrap_or(0);
                let thinking_tokens =
                    reported_reasoning_tokens.filter(|thinking| *thinking <= output_tokens);
                StepMark {
                    item: StepAdmissionItem {
                        preamble_id: prompt.preamble_id.into_inner(),
                        id: format!("step:{response_id}"),
                        response_id: response_id.to_string(),
                        completed_at_ms: crate::turn_timing::now_unix_timestamp_ms(),
                        read_tokens,
                        thinking_tokens,
                        output_tokens: output_tokens - thinking_tokens.unwrap_or(0),
                        call_ids: members.calls,
                        message_ids: members.messages,
                        admission: Admission::Pending,
                    },
                    turn_id: turn_context.sub_id.clone(),
                    basis: StepBasis::Measured(Baseline {
                        model: model.to_string(),
                        history_version,
                        prompt_len: prompt.prompt_len,
                        output_tokens,
                    }),
                }
            });
            let pending = mark.as_ref().map(|mark| mark.item.clone());
            (
                std::mem::replace(&mut state.step_mark, mark),
                pending,
                history_version,
            )
        };
        if let Some(item) = pending {
            self.emit_step_item(
                turn_context,
                &turn_context.sub_id,
                TurnItem::StepAdmission(item),
            )
            .await;
        }
        let Some(mut previous) = previous else {
            return;
        };
        let measured = allocation::measure(
            match &previous.basis {
                StepBasis::Measured(baseline) => Some(baseline),
                StepBasis::Replayed => None,
            },
            (&previous.item.response_id, previous.item.read_tokens),
            prompt.previous,
            model,
            history_version,
            prompt.prompt_len,
            read_tokens,
        );
        let Some(measured) = measured else {
            previous.item.admission = Admission::Severed;
            self.emit_step_item(
                turn_context,
                &previous.turn_id,
                TurnItem::StepAdmission(previous.item),
            )
            .await;
            return;
        };
        let session = Arc::clone(self);
        let turn_context = Arc::clone(turn_context);
        // Tokenizing large or pathological text must not hold up the turn.
        tokio::spawn(async move {
            match tokio::task::spawn_blocking(move || seal(previous, measured)).await {
                Ok((turn_id, item)) => {
                    session
                        .emit_step_item(&turn_context, &turn_id, TurnItem::StepAdmission(item))
                        .await;
                }
                Err(error) => tracing::warn!(%error, "step admission measurement failed"),
            }
        });
    }

    /// The transport passes the projected input. A charge may annotate a disclosure,
    /// but a missing charge can never suppress one.
    pub(super) async fn disclose(
        &self,
        step: &StepContext,
        prepared: &PreparedStepAdmission,
        input: Submission<'_>,
    ) {
        if let Some(id) = self.disclose_preamble(&step.turn, &input).await {
            prepared.preamble_id.get_or_init(|| id);
        }
        let items = input.items;
        let mut projection = self.transcript.projection();
        let Admitted {
            arrivals: mut rows,
            prompts,
            ..
        } = admit(items, &mut projection, Purpose::Feed);
        // Match bills to the canonical sources, but disclose what the adapter
        // rendered. Grouping the side-chat boundary must not drop its second block.
        let mut extra = Vec::new();
        if let Some(native) = input.native {
            // An existing transcript item can own the original text, but
            // never an envelope the adapter subsequently wrapped around it.
            let canonical = rows.len();
            for &source_index in native.renderings().keys() {
                if rows[..canonical]
                    .binary_search_by_key(&source_index, |row| row.source_index)
                    .is_err()
                {
                    rows.push(Incoming {
                        kind: ArrivalKind::Injection,
                        source_index,
                        source: ArrivalSource::Unavailable,
                        label: "Claude context".into(),
                    });
                }
            }
            if rows.len() != canonical {
                rows.sort_unstable_by_key(|row| row.source_index);
            }
            extra.push((
                "Claude subscription",
                ArrivalSource::Captured {
                    blocks: native.preface().to_vec(),
                },
            ));
        }
        if let Some(format) = input.format {
            extra.push(("Output format", format));
        }
        if let Some(text) = input.declarations
            && text != "[]"
        {
            rows.push(Incoming {
                kind: ArrivalKind::Injection,
                source_index: items.len(),
                source: ArrivalSource::ToolDeclarations {
                    text: text.into_owned(),
                },
                label: "Tool declarations".to_owned(),
            });
        }
        for (label, source) in extra {
            rows.push(Incoming {
                kind: ArrivalKind::Injection,
                source_index: items.len(),
                source,
                label: label.into(),
            });
        }
        if rows.is_empty() {
            return;
        }
        let announced_at_ms = crate::turn_timing::now_unix_timestamp_ms();
        let standalone = format!("context:{}", uuid::Uuid::now_v7());
        let mut next = 0;
        for (index, incoming) in rows.into_iter().enumerate() {
            let rendered = input
                .native
                .and_then(|request| request.renderings().get(&incoming.source_index))
                .map(|rendered| {
                    let mut blocks = rendered.clone();
                    if let ResponseItem::Message { content, .. } = &items[incoming.source_index]
                        && let ArrivalSource::Captured { blocks: original } = &incoming.source
                    {
                        blocks.extend(
                            original
                                .iter()
                                .skip(content.iter().filter_map(readable).count())
                                .cloned(),
                        );
                    }
                    ArrivalSource::Captured { blocks }
                });
            let source = rendered.as_ref().unwrap_or(&incoming.source);
            if projection.has_arrival(incoming.kind, &incoming.label, source) {
                continue;
            }
            let bill = prepared.previous.as_ref().and_then(|capture| {
                let position = capture
                    .admitted
                    .arrivals
                    .iter()
                    .enumerate()
                    .skip(next)
                    .find(|(_, item)| {
                        item.kind == incoming.kind
                            && item.label == incoming.label
                            && item.source == incoming.source
                    })?
                    .0;
                Some((&capture.response_id, position))
            });
            let (response_id, slot) = bill.unwrap_or((&standalone, index));
            if bill.is_some() {
                next = slot + 1;
            }
            let item = ArrivalItem {
                id: arrival_id(response_id, slot),
                response_id: response_id.clone(),
                announced_at_ms,
                placement: arrival_placement(&prompts, incoming.source_index),
                kind: incoming.kind,
                source: rendered.unwrap_or(incoming.source),
                label: incoming.label,
                text: None,
            };
            self.emit_step_item(&step.turn, &step.turn.sub_id, TurnItem::Arrival(item))
                .await;
        }
    }

    async fn emit_step_item(&self, turn_context: &TurnContext, turn_id: &str, item: TurnItem) {
        self.send_event(
            turn_context,
            EventMsg::ItemCompleted(ItemCompletedEvent {
                thread_id: self.thread_id,
                turn_id: turn_id.to_string(),
                item,
                started_at_ms: None,
                content_token_count: None,
                completed_at_ms: crate::turn_timing::now_unix_timestamp_ms(),
            }),
        )
        .await;
    }
}

/// Human transcript alias only; history preparation remains the owner of model item IDs.
pub(super) fn user_response_item_id(
    items: &[codex_history::ResponseItemEnvelope],
) -> Option<codex_protocol::ResponseItemId> {
    items.iter().find_map(|envelope| {
        let ResponseItem::Message {
            id,
            internal_chat_message_metadata_passthrough: Some(metadata),
            ..
        } = &envelope.item
        else {
            return None;
        };
        metadata
            .content_item_kinds
            .as_ref()
            .filter(|kinds| {
                !kinds.is_empty() && kinds.iter().all(|kind| kind.0.starts_with("user."))
            })
            .and(id.clone())
    })
}

/// Only an actual prompt can anchor an arrival. An id-less legacy prompt
/// still blocks us from claiming the next prompt's position.
fn arrival_placement(
    prompts: &[(usize, Option<codex_protocol::ResponseItemId>)],
    source_index: usize,
) -> Option<codex_protocol::step_admission::ArrivalPlacement> {
    use codex_protocol::step_admission::ArrivalPlacement;
    use codex_protocol::step_admission::ArrivalSide;
    let next = prompts.partition_point(|(index, _)| *index <= source_index);
    let (target, side) = match prompts.get(next) {
        Some(target) => (target, ArrivalSide::Before),
        None => (prompts.last()?, ArrivalSide::After),
    };
    Some(ArrivalPlacement {
        user_response_item_id: target.1.clone()?,
        side,
    })
}

/// One arrival's id, shared by its announcement and its step's seal.
fn arrival_id(response_id: &str, index: usize) -> String {
    format!("arrival:{response_id}:{index}")
}

fn side_boundary(content: &[ContentItem]) -> bool {
    matches!(content, [ContentItem::InputText { text }] if text.lines().next() == Some(SIDE_BOUNDARY_TITLE))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Billing,
    Feed,
}

/// One exhaustive classification for both uses. Only billing copies covered tool results;
/// only the feed can spend previously published witnesses.
fn admit(items: &[ResponseItem], projection: &mut Projection, purpose: Purpose) -> Admitted {
    let mut admitted = Admitted {
        results: (purpose == Purpose::Billing).then(Vec::new),
        prompts: Vec::new(),
        arrivals: Vec::new(),
    };
    let mut input = items.iter().enumerate().peekable();
    while let Some((source_index, item)) = input.next() {
        match item {
            ResponseItem::Message { role, content, .. } => {
                let kind = match projection.take_message(item) {
                    Some(MessageOwner::Reply) => continue,
                    Some(MessageOwner::Prompt(id)) if purpose == Purpose::Feed => {
                        admitted.prompts.push((source_index, id));
                        continue;
                    }
                    Some(MessageOwner::Prompt(_)) => ArrivalKind::User,
                    None => ArrivalKind::Injection,
                };
                let mut blocks: Vec<_> = content
                    .iter()
                    .filter_map(readable)
                    .filter(|text| {
                        purpose == Purpose::Billing || !projection.has_prefix(role, text)
                    })
                    .map(str::to_owned)
                    .collect();
                if blocks.is_empty() {
                    continue;
                }
                let label = if role == "developer"
                    && blocks
                        .iter()
                        .any(|text| SideConversationPolicy::matches_text(text))
                    && let Some((_, ResponseItem::Message { role, content, .. })) = input.peek()
                    && role == "user"
                    && side_boundary(content)
                {
                    blocks.extend(content.iter().filter_map(readable).map(str::to_owned));
                    input.next();
                    "Side conversation".into()
                // Some adapters remove internal content kinds. Recognizing a
                // label here never waives the need for a matching receipt.
                } else if crate::context::ForkNotice::is_notice(item)
                    || role == "user"
                        && matches!(blocks.as_slice(), [text] if crate::context::ForkNotice::matches_text(text))
                {
                    "Fork".into()
                } else if role == "assistant" {
                    "Assistant context".into()
                } else {
                    context_label(&blocks.join("\n"))
                };
                admitted.arrivals.push(Incoming {
                    source_index,
                    kind,
                    source: ArrivalSource::Captured { blocks },
                    label,
                });
            }
            ResponseItem::AgentMessage {
                author, content, ..
            } => {
                let blocks: Vec<_> = content
                    .iter()
                    .filter_map(|part| match part {
                        codex_protocol::models::AgentMessageInputContent::InputText { text } => {
                            Some(text.clone())
                        }
                        codex_protocol::models::AgentMessageInputContent::EncryptedContent {
                            ..
                        } => None,
                    })
                    .collect();
                admitted.arrivals.push(Incoming {
                    source_index,
                    kind: ArrivalKind::InterAgent,
                    label: author.clone(),
                    source: if blocks.is_empty() {
                        ArrivalSource::Unavailable
                    } else {
                        ArrivalSource::Captured { blocks }
                    },
                });
            }
            ResponseItem::AdditionalTools { tools, .. } => {
                admitted.arrivals.push(Incoming {
                    source_index,
                    kind: ArrivalKind::Injection,
                    label: "Additional tools".to_string(),
                    source: serde_json::to_string(tools)
                        .map_or(ArrivalSource::Unavailable, |text| {
                            ArrivalSource::ToolDeclarations { text }
                        }),
                });
            }
            ResponseItem::ConfigurationUpdate { .. } => admitted.arrivals.push(Incoming {
                source_index,
                kind: ArrivalKind::Injection,
                label: "Configuration update".to_string(),
                source: serialized(item),
            }),
            ResponseItem::NativeCompaction {
                compaction: NativeCompaction::Anthropic(summary),
                ..
            } => {
                admitted.arrivals.push(Incoming {
                    source_index,
                    kind: ArrivalKind::Injection,
                    label: "Compaction summary".into(),
                    source: ArrivalSource::Captured {
                        blocks: vec![summary.content().to_owned()],
                    },
                });
            }
            ResponseItem::Compaction { .. }
            | ResponseItem::ContextCompaction { .. }
            | ResponseItem::CompactionTrigger {} => admitted.arrivals.push(Incoming {
                source_index,
                kind: ArrivalKind::Injection,
                label: "Compaction".to_string(),
                source: ArrivalSource::Unavailable,
            }),
            ResponseItem::FunctionCallOutput {
                call_id, output, ..
            } => admitted.tool_result(
                projection,
                purpose,
                source_index,
                call_id.as_deref(),
                &output.body,
            ),
            ResponseItem::CustomToolCallOutput {
                call_id, output, ..
            } => admitted.tool_result(
                projection,
                purpose,
                source_index,
                Some(call_id),
                &output.body,
            ),
            ResponseItem::ToolSearchOutput { tools, .. } => {
                if let Ok(text) = serde_json::to_string(tools) {
                    if let Some(results) = &mut admitted.results {
                        results.push(text);
                    } else if purpose == Purpose::Feed && text != "[]" {
                        admitted.arrivals.push(Incoming {
                            source_index,
                            kind: ArrivalKind::Injection,
                            label: "Tool search".into(),
                            source: ArrivalSource::ToolDeclarations { text },
                        });
                    }
                }
            }
            ResponseItem::FunctionCall {
                call_id,
                name,
                namespace,
                arguments: payload,
                ..
            }
            | ResponseItem::CustomToolCall {
                call_id,
                name,
                namespace,
                input: payload,
                ..
            } => {
                if purpose == Purpose::Feed
                    && !projection.has_call(call_id, namespace.as_deref(), name, payload)
                {
                    let tool = namespace
                        .as_ref()
                        .map_or_else(|| name.clone(), |ns| format!("{ns}.{name}"));
                    admitted.arrivals.push(Incoming {
                        source_index,
                        kind: ArrivalKind::Injection,
                        label: format!("Tool input · {tool}"),
                        source: ArrivalSource::Captured {
                            blocks: vec![payload.clone()],
                        },
                    });
                }
            }
            // Provider state and replay of native actions have separate
            // Thought and action cells. They are not instruction channels.
            ResponseItem::Reasoning { .. }
            | ResponseItem::LocalShellCall { .. }
            | ResponseItem::ToolSearchCall { .. }
            | ResponseItem::WebSearchCall { .. }
            | ResponseItem::ImageGenerationCall { .. }
            | ResponseItem::RejectedToolCall { .. }
            | ResponseItem::Other => {}
        }
    }
    admitted
}

impl Admitted {
    fn tool_result(
        &mut self,
        projection: &mut Projection,
        purpose: Purpose,
        source_index: usize,
        call_id: Option<&str>,
        body: &FunctionCallOutputBody,
    ) {
        match purpose {
            Purpose::Feed => {
                if projection.has_output(call_id, body) {
                    return;
                }
                let blocks: Vec<_> = output_text(body).map(str::to_owned).collect();
                if !blocks.is_empty() {
                    self.arrivals.push(Incoming {
                        source_index,
                        kind: ArrivalKind::Injection,
                        label: "Tool output".into(),
                        source: ArrivalSource::Captured { blocks },
                    });
                }
            }
            Purpose::Billing => {
                if matches!(body, FunctionCallOutputBody::ContentItems(items)
                    if items.iter().any(|part| !matches!(part, FunctionCallOutputContentItem::InputText { .. })))
                {
                    self.results = None;
                } else if let Some(results) = &mut self.results {
                    results.extend(output_text(body).map(str::to_owned));
                }
            }
        }
    }
}

fn serialized(item: &ResponseItem) -> ArrivalSource {
    serde_json::to_string(item).map_or(ArrivalSource::Unavailable, |text| ArrivalSource::Captured {
        blocks: vec![text],
    })
}

/// Counts the step's shares and splits what it received among them.
fn seal(
    mut mark: StepMark,
    measurement: allocation::Measurement<Admitted>,
) -> (String, StepAdmissionItem) {
    let admitted = measurement.admitted();
    let local = std::iter::once(admitted.results.as_ref().map(|results| {
        results.iter().fold(0u64, |total, text| {
            total.saturating_add(count_o200k_text(text))
        })
    }))
    .chain(
        admitted
            .arrivals
            .iter()
            .map(|arrival| count_o200k_arrival(&arrival.source)),
    )
    .collect::<Vec<_>>();
    let Some((allocation::Bill { shares, basis }, admitted)) = measurement.bill(&local) else {
        mark.item.admission = Admission::Severed;
        return (mark.turn_id, mark.item);
    };
    let (released, precision) = match basis {
        allocation::Basis::Shortfall(tokens) => (tokens, AdmissionPrecision::Disturbed),
        allocation::Basis::Single => (0, AdmissionPrecision::Exact),
        allocation::Basis::Shared => (0, AdmissionPrecision::Apportioned),
    };
    mark.item.admission = Admission::Sealed(SealedAdmission {
        self_tokens: shares[0],
        arrivals: admitted
            .arrivals
            .into_iter()
            .zip(&shares[1..])
            .enumerate()
            .map(|(index, (incoming, tokens))| Arrival {
                id: arrival_id(&mark.item.response_id, index),
                kind: incoming.kind,
                label: incoming.label,
                tokens: *tokens,
            })
            .collect(),
        released_tokens: released,
        precision,
    });
    (mark.turn_id, mark.item)
}

#[cfg(test)]
#[path = "step_admission_tests.rs"]
mod tests;
