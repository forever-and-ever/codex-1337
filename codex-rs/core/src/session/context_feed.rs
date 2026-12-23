//! TELOS(context-feed): only a receipt, not a role or a token delta, covers input.
//! Keep one small index per live session. Rebuild it from the same transcript
//! events on resume; the index is neither a second transcript nor model input.

use super::Session;
use super::step_admission::PreparedStepAdmission;
use super::step_context::StepContext;
use crate::client_common::Prompt;
use codex_api::AnthropicRequest;
use codex_api::ResponsesApiRequest;
use codex_history::ResponseItemEnvelope;
use codex_history::RolloutItem;
use codex_protocol::ContextSource;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::step_admission::ArrivalKind;
use codex_protocol::step_admission::ArrivalSource;
use codex_rollout::TranscriptStamp as Stamp;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

fn input_stamp(role: &str, id: &str, content: &[ContentItem]) -> Stamp {
    if role == "user" {
        // The transcript represents an attachment once, not as text
        // labels around a second copy of the media.
        Stamp::message(
            role,
            id,
            crate::event_mapping::user_input_parts(content).filter_map(|(_, part)| readable(part)),
        )
    } else {
        Stamp::message(role, id, content.iter().filter_map(readable))
    }
}

fn call_stamp(id: &str, namespace: Option<&str>, name: &str, payload: &str) -> Stamp {
    Stamp::new(["call", id, namespace.unwrap_or_default(), name, payload])
}

fn arrival_stamp(kind: ArrivalKind, label: &str, source: &ArrivalSource) -> Stamp {
    let class = match kind {
        ArrivalKind::Injection => "injection",
        ArrivalKind::InterAgent => "agent",
        ArrivalKind::User => "user",
    };
    match source {
        ArrivalSource::Captured { blocks } => Stamp::new(
            [class, label]
                .into_iter()
                .chain(blocks.iter().map(String::as_str)),
        ),
        ArrivalSource::ToolDeclarations { text } => Stamp::new(["tools", text]),
        ArrivalSource::Unavailable | ArrivalSource::Legacy => Stamp::new([class, label]),
    }
}

pub(super) fn readable(content: &ContentItem) -> Option<&str> {
    match content {
        ContentItem::InputText { text } | ContentItem::OutputText { text, .. } => Some(text),
        ContentItem::InputImage { .. } | ContentItem::InputAudio { .. } => None,
    }
}

pub(super) fn output_text(body: &FunctionCallOutputBody) -> impl Iterator<Item = &str> {
    let (plain, parts) = match body {
        FunctionCallOutputBody::Text(text) => (Some(text.as_str()), &[][..]),
        FunctionCallOutputBody::ContentItems(items) => (None, items.as_slice()),
    };
    plain
        .into_iter()
        .chain(parts.iter().filter_map(|part| match part {
            FunctionCallOutputContentItem::InputText { text } => Some(text.as_str()),
            FunctionCallOutputContentItem::InputAudio { .. }
            | FunctionCallOutputContentItem::InputImage { .. }
            | FunctionCallOutputContentItem::EncryptedContent { .. } => None,
        }))
}

#[derive(Default)]
pub(super) struct Transcript(Mutex<Projection>);

/// A live ledger is append-only within a window. Only request-local
/// projections spend its witnesses, once per occurrence.
#[derive(Clone, Default)]
pub(super) struct Projection {
    messages: HashMap<Stamp, usize>,
    window: HashMap<Stamp, usize>,
}

impl Projection {
    fn prefix(&mut self, sources: &[ContextSource]) {
        for part in sources {
            let key = match part {
                ContextSource::Prompt { label, text } => {
                    let role = if label == "Base instructions" {
                        "developer"
                    } else {
                        label.as_str()
                    };
                    Stamp::new(["prefix", role, text])
                }
                ContextSource::ToolDeclarations { text } => Stamp::new(["tools", text]),
            };
            *self.window.entry(key).or_default() += 1;
        }
    }

    fn observe(&mut self, item: &TurnItem) {
        match item {
            TurnItem::UserMessage(user) => {
                *self.messages.entry(Stamp::prompt(user)).or_default() += 1;
            }
            TurnItem::AgentMessage(reply) => {
                let key = Stamp::message(
                    "assistant",
                    &reply.id,
                    reply.content.iter().map(|part| {
                        let AgentMessageContent::Text { text } = part;
                        text.as_str()
                    }),
                );
                *self.messages.entry(key).or_default() += 1;
            }
            TurnItem::ToolInput(input) => {
                let key = call_stamp(
                    &input.call_id,
                    input.name.namespace.as_deref(),
                    &input.name.name,
                    input.payload.text(),
                );
                // Live, paginated and legacy projections upsert the same call ID.
                self.messages.insert(key, 1);
            }
            TurnItem::FunctionCallOutput(output) => {
                let id = output.call_id.as_deref().unwrap_or_default();
                let key = Stamp::message("tool", id, output_text(&output.output));
                *self.messages.entry(key).or_default() += 1;
            }
            TurnItem::Preamble(prefix) => self.prefix(&prefix.sources),
            TurnItem::Arrival(row) => {
                *self
                    .window
                    .entry(arrival_stamp(row.kind, &row.label, &row.source))
                    .or_default() += 1;
            }
            _ => {}
        }
    }
}

impl Transcript {
    fn lock(&self) -> std::sync::MutexGuard<'_, Projection> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn observe(&self, event: &EventMsg) {
        if let EventMsg::ItemCompleted(completed) = event
            && matches!(
                &completed.item,
                TurnItem::UserMessage(_)
                    | TurnItem::AgentMessage(_)
                    | TurnItem::Arrival(_)
                    | TurnItem::Preamble(_)
                    | TurnItem::ToolInput(_)
                    | TurnItem::FunctionCallOutput(_)
            )
        {
            let mut receipts = self.lock();
            if matches!(completed.item, TurnItem::Preamble(_)) {
                // Live compaction opens a window. During replay the Compacted
                // record does this instead: older preambles can follow arrivals.
                receipts.window.clear();
            }
            receipts.observe(&completed.item);
        }
    }

    /// The paginated reader can start at this checkpoint, with none of
    /// the events that witnessed its retained input. Save the intersection,
    /// not the entire ledger, and spend each occurrence at most once.
    pub(super) fn checkpoint(&self, replacement: &[ResponseItemEnvelope]) -> Vec<String> {
        let mut seen = self.projection();
        replacement
            .iter()
            .filter_map(|entry| seen.claim_message(&entry.item))
            .map(|(_, stamp)| stamp.encoded())
            .collect()
    }

    pub(super) fn restore(&self, items: &[RolloutItem]) {
        let mut receipts = Projection::default();
        // A full replay already contains the events. Never spend the same
        // prompt twice by counting a checkpoint as another publication.
        let suffix = match items {
            [RolloutItem::SessionMeta(_), tail @ ..] => tail,
            _ => items,
        };
        if let [RolloutItem::Compacted(checkpoint), ..] = suffix
            && let Some(replacement) = &checkpoint.replacement_history
            && let Some(saved) = checkpoint
                .resume_metadata
                .as_ref()
                .and_then(|metadata| metadata.transcript_messages.as_deref())
        {
            receipts.restore_messages(saved, replacement);
        }
        for item in items {
            match item {
                RolloutItem::EventMsg { event, .. } => match event.native_event() {
                    EventMsg::ItemCompleted(completed) => receipts.observe(&completed.item),
                    // Legacy rollouts keep the conversation as text events, not items.
                    EventMsg::UserMessage(user) => {
                        let id = user.source_response_item_id.as_deref().unwrap_or_default();
                        let key =
                            Stamp::message("user", id, std::iter::once(user.message.as_str()));
                        *receipts.messages.entry(key).or_default() += 1;
                    }
                    EventMsg::AgentMessage(reply) => {
                        let key = Stamp::message(
                            "assistant",
                            "",
                            std::iter::once(reply.message.as_str()),
                        );
                        *receipts.messages.entry(key).or_default() += 1;
                    }
                    _ => {}
                },
                RolloutItem::ResponseItem(envelope) => {
                    // The legacy feed derives this row directly from the call.
                    if let Some(input) =
                        codex_protocol::tool_input::ToolInput::capture(&envelope.item)
                    {
                        receipts.observe(&TurnItem::ToolInput(input));
                    }
                }
                RolloutItem::Compacted(_) => receipts.window.clear(),
                _ => {}
            }
        }
        *self.lock() = receipts;
    }

    pub(super) fn projection(&self) -> Projection {
        self.lock().clone()
    }
}

fn spend(count: Option<&mut usize>) -> bool {
    if let Some(remaining) = count
        && *remaining > 0
    {
        *remaining -= 1;
        return true;
    }
    false
}

pub(super) enum MessageOwner {
    Prompt(Option<codex_protocol::ResponseItemId>),
    Reply,
}

impl Projection {
    pub(super) fn restore_messages(
        &mut self,
        saved: &[String],
        replacement: &[ResponseItemEnvelope],
    ) {
        // A fork can inherit a filtered checkpoint. Intersect again so a
        // removed item cannot cover a new arrival with the same payload.
        let mut recorded = HashMap::new();
        for encoded in saved {
            *recorded.entry(encoded.as_str()).or_default() += 1;
        }
        for entry in replacement {
            if let ResponseItem::Message {
                role, id, content, ..
            } = &entry.item
                && matches!(role.as_str(), "user" | "assistant")
            {
                let stamp = input_stamp(role, id.as_deref().unwrap_or_default(), content);
                if spend(recorded.get_mut(stamp.encoded().as_str())) {
                    *self.messages.entry(stamp).or_default() += 1;
                }
            }
        }
    }

    pub(super) fn take_message(&mut self, item: &ResponseItem) -> Option<MessageOwner> {
        self.claim_message(item).map(|(owner, _)| owner)
    }

    fn claim_message(&mut self, item: &ResponseItem) -> Option<(MessageOwner, Stamp)> {
        let ResponseItem::Message {
            id, role, content, ..
        } = item
        else {
            return None;
        };
        if !matches!(role.as_str(), "user" | "assistant") {
            return None;
        }
        let stamp = input_stamp(role, id.as_deref().unwrap_or_default(), content);
        let alias = if spend(self.messages.get_mut(&stamp)) {
            id.clone()
        } else if id.is_some() && spend(self.messages.get_mut(&input_stamp(role, "", content))) {
            None
        } else {
            return None;
        };
        let owner = if role == "user" {
            MessageOwner::Prompt(alias)
        } else {
            MessageOwner::Reply
        };
        Some((owner, stamp))
    }

    pub(super) fn has_call(
        &mut self,
        id: &str,
        namespace: Option<&str>,
        name: &str,
        payload: &str,
    ) -> bool {
        spend(
            self.messages
                .get_mut(&call_stamp(id, namespace, name, payload)),
        )
    }

    pub(super) fn has_output(
        &mut self,
        call_id: Option<&str>,
        output: &FunctionCallOutputBody,
    ) -> bool {
        spend(self.messages.get_mut(&Stamp::message(
            "tool",
            call_id.unwrap_or_default(),
            output_text(output),
        )))
    }

    pub(super) fn has_prefix(&mut self, role: &str, text: &str) -> bool {
        spend(self.window.get_mut(&Stamp::new(["prefix", role, text])))
    }

    pub(super) fn has_arrival(
        &mut self,
        kind: ArrivalKind,
        label: &str,
        source: &ArrivalSource,
    ) -> bool {
        spend(self.window.get_mut(&arrival_stamp(kind, label, source)))
    }
}

/// Exemptions apply to a request, never to text subsequently put in a chat.
#[derive(Clone, Copy)]
pub(crate) enum Waiver {
    Compaction,
    Auxiliary,
    ConnectionSetup,
}

/// The transport accepts this borrow, not a freely replaceable prompt and
/// a separate "already audited" bit.
#[derive(Clone, Copy)]
pub(crate) struct Dispatch<'a> {
    prompt: &'a Arc<Prompt>,
    owner: Audience<'a>,
}

#[derive(Clone, Copy)]
enum Audience<'a> {
    Conversation(&'a Session, &'a StepContext, &'a PreparedStepAdmission),
    Exempt { _reason: Waiver },
}

impl<'a> Dispatch<'a> {
    pub(super) fn conversation(
        session: &'a Session,
        step: &'a StepContext,
        prompt: &'a Arc<Prompt>,
        prepared: &'a PreparedStepAdmission,
    ) -> Self {
        Self {
            prompt,
            owner: Audience::Conversation(session, step, prepared),
        }
    }

    pub(crate) fn exempt(prompt: &'a Arc<Prompt>, reason: Waiver) -> Self {
        Self {
            prompt,
            owner: Audience::Exempt { _reason: reason },
        }
    }

    pub(crate) fn prompt(self) -> &'a Prompt {
        self.prompt
    }

    // The transports release their concrete request only after inspecting its
    // final contents. Do this before stripping item IDs or taking a WS delta.
    pub(crate) async fn responses(
        self,
        request: ResponsesApiRequest,
    ) -> (&'a Arc<Prompt>, ResponsesApiRequest) {
        if let Audience::Conversation(session, step, prepared) = self.owner {
            // Deliberately exhaustive. Classify new channels here, even those
            // outside the message list. Routing and credentials are never input.
            let ResponsesApiRequest {
                input,
                tools,
                text,
                model: _,
                stream: _,
                service_tier: _,
                openrouter: _,
                tool_choice: _,
                parallel_tool_calls: _,
                reasoning: _,
                store: _,
                stream_options: _,
                include: _,
                prompt_cache_key: _,
                prompt_cache_options: _,
                client_metadata: _,
                access_programs: _,
                request_country: _,
            } = &request;
            Box::pin(
                session.disclose(
                    step,
                    prepared,
                    Submission {
                        prompt: self.prompt,
                        items: input,
                        declarations: tools
                            .as_ref()
                            .map(|t| Cow::Borrowed(t.as_raw_value().get())),
                        format: text
                            .as_ref()
                            .and_then(|controls| controls.format.as_ref())
                            .map(format_source),
                        native: None,
                    },
                ),
            )
            .await;
        }
        (self.prompt, request)
    }

    pub(crate) async fn anthropic(
        self,
        request: AnthropicRequest,
    ) -> (&'a Arc<Prompt>, AnthropicRequest) {
        if let Audience::Conversation(session, step, prepared) = self.owner {
            Box::pin(session.disclose(
                step,
                prepared,
                Submission {
                    prompt: self.prompt,
                    items: &self.prompt.input,
                    declarations: serde_json::to_string(request.tools()).ok().map(Cow::Owned),
                    format: request.output_format().map(format_source),
                    native: Some(&request),
                },
            ))
            .await;
        }
        (self.prompt, request)
    }
}

/// Textual inputs only. Never forward the serialized request, reasoning
/// signatures, media bytes or transport metadata to the transcript.
pub(super) struct Submission<'a> {
    pub(super) prompt: &'a Prompt,
    pub(super) items: &'a [ResponseItem],
    pub(super) declarations: Option<Cow<'a, str>>,
    pub(super) format: Option<ArrivalSource>,
    pub(super) native: Option<&'a AnthropicRequest>,
}

fn format_source(format: &impl serde::Serialize) -> ArrivalSource {
    serde_json::to_string(format).map_or(ArrivalSource::Unavailable, |text| {
        ArrivalSource::Captured { blocks: vec![text] }
    })
}
