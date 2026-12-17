use super::ChatWidget;
use crate::key_hint::KeyBindingListExt;
use codex_protocol::ThreadId;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::openai_models::SPEED_TIER_FAST;
use codex_protocol::openrouter::OpenRouterTransport;
use crossterm::event::KeyEvent;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

const DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Clone, PartialEq, Eq)]
enum Speed {
    Slow,
    Standard,
    Tier(String),
}

impl Speed {
    fn tier(self) -> String {
        match self {
            Self::Tier(tier) => tier,
            Self::Slow | Self::Standard => SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_owned(),
        }
    }
}

struct SpeedSelection {
    thread_id: ThreadId,
    provider: String,
    model: String,
    base: Speed,
    target: Speed,
    deadline: Instant,
}

#[derive(Default)]
pub(super) struct SpeedShortcut {
    state: Option<SpeedChange>,
}

enum SpeedChange {
    Stepping(SpeedSelection),
    Applying(Uuid),
}

pub(crate) struct OpenRouterSpeedChange {
    pub(crate) id: Uuid,
    pub(crate) thread_id: ThreadId,
    pub(crate) transport: OpenRouterTransport,
    pub(crate) tier: String,
}

impl SpeedSelection {
    fn matches(&self, chat: &ChatWidget, current: &Speed) -> bool {
        Some(self.thread_id) == chat.thread_id
            && self.provider == chat.config.model_provider_id
            && self.model == chat.current_model()
            && &self.base == current
    }
}

impl ChatWidget {
    pub(super) fn handle_speed_shortcut(&mut self, event: KeyEvent) -> bool {
        let up = self.chat_keymap.increase_speed.is_pressed(event);
        if !up && !self.chat_keymap.decrease_speed.is_pressed(event) {
            return false;
        }
        if !self.bottom_pane.no_modal_or_popup_active() {
            return false;
        }
        if !self.can_change_speed() {
            return true;
        }
        if self.openrouter_speed_change_in_progress() {
            return true;
        }

        let base = self.effective_speed();
        let choices = self.speed_choices().collect::<Vec<_>>();
        let current = match &self.speed_shortcut.state {
            Some(SpeedChange::Stepping(selection)) if selection.matches(self, &base) => {
                &selection.target
            }
            _ => &base,
        };
        let index = choices
            .iter()
            .position(|choice| choice == current)
            .or_else(|| choices.iter().position(|choice| *choice == Speed::Standard));
        let target = index
            .and_then(|index| {
                if up {
                    Some(index + 1)
                } else {
                    index.checked_sub(1)
                }
            })
            .and_then(|index| choices.get(index))
            .unwrap_or(current);
        if self.session_draft == Some(super::SessionDraft::Editing) {
            let target = target.clone();
            self.set_openrouter_transport(if target == Speed::Slow {
                OpenRouterTransport::Batch
            } else {
                OpenRouterTransport::Live
            });
            self.set_service_tier(Some(target.tier()));
            return true;
        }
        let Some(thread_id) = self.thread_id else {
            return true;
        };
        self.speed_shortcut.state = (target != &base).then(|| {
            SpeedChange::Stepping(SpeedSelection {
                thread_id,
                provider: self.config.model_provider_id.clone(),
                model: self.current_model().to_owned(),
                base: base.clone(),
                target: target.clone(),
                deadline: Instant::now() + DEBOUNCE,
            })
        });
        true
    }

    pub(crate) fn speed_shortcut_deadline(&self) -> Option<Instant> {
        match &self.speed_shortcut.state {
            Some(SpeedChange::Stepping(selection)) => Some(selection.deadline),
            _ => None,
        }
    }

    pub(crate) fn cancel_pending_speed_shortcut(&mut self) {
        if self.speed_shortcut_deadline().is_some() {
            self.speed_shortcut.state = None;
        }
    }

    pub(crate) fn commit_speed_shortcut(&mut self, now: Instant) -> Option<OpenRouterSpeedChange> {
        if self
            .speed_shortcut_deadline()
            .is_none_or(|deadline| deadline > now)
        {
            return None;
        }
        let Some(SpeedChange::Stepping(selection)) = self.speed_shortcut.state.take() else {
            return None;
        };
        if !self.can_change_speed()
            || !selection.matches(self, &self.effective_speed())
            || !self.speed_choices().any(|speed| speed == selection.target)
        {
            return None;
        }

        if self.on_openrouter()
            && (selection.base == Speed::Slow || selection.target == Speed::Slow)
        {
            let transport = if selection.target == Speed::Slow {
                OpenRouterTransport::Batch
            } else {
                OpenRouterTransport::Live
            };
            let id = Uuid::new_v4();
            self.speed_shortcut.state = Some(SpeedChange::Applying(id));
            return Some(OpenRouterSpeedChange {
                id,
                thread_id: selection.thread_id,
                transport,
                tier: selection.target.tier(),
            });
        }

        self.set_service_tier_selection(Some(selection.target.tier()));
        None
    }

    pub(crate) fn finish_openrouter_speed_change(
        &mut self,
        change: OpenRouterSpeedChange,
        result: Result<(), String>,
    ) {
        if self.thread_id != Some(change.thread_id)
            || !matches!(self.speed_shortcut.state, Some(SpeedChange::Applying(id)) if id == change.id)
        {
            return;
        }
        self.speed_shortcut.state = None;
        match result {
            Ok(()) => {
                self.config.openrouter_transport = change.transport;
                self.set_service_tier(Some(change.tier));
            }
            Err(error) => self.add_error_message(error),
        }
    }

    pub(super) fn openrouter_speed_change_in_progress(&self) -> bool {
        matches!(&self.speed_shortcut.state, Some(SpeedChange::Applying(_)))
    }

    pub(crate) fn set_openrouter_transport(&mut self, transport: OpenRouterTransport) {
        self.config.openrouter_transport = transport;
    }

    pub(crate) fn openrouter_batch_selected(&self) -> bool {
        self.on_openrouter() && self.config.openrouter_transport == OpenRouterTransport::Batch
    }

    fn can_change_speed(&self) -> bool {
        !self.blocks_direct_input && !self.active_side_conversation && !self.is_read_only_view()
    }

    fn effective_speed(&self) -> Speed {
        if self.openrouter_batch_selected() {
            Speed::Slow
        } else {
            self.current_service_tier()
                .filter(|tier| *tier != SERVICE_TIER_DEFAULT_REQUEST_VALUE)
                .map_or(Speed::Standard, |tier| Speed::Tier(tier.to_owned()))
        }
    }

    fn speed_choices(&self) -> impl Iterator<Item = Speed> + use<> {
        let model = self.current_model();
        let models = self.model_catalog.models();
        let mut fast = None;
        let mut ultrafast = None;
        for tier in self.available_model_service_tiers() {
            if tier.id == "ultrafast" {
                ultrafast = Some(Speed::Tier(tier.id.clone()));
            } else if tier.name.eq_ignore_ascii_case(SPEED_TIER_FAST) {
                fast = Some(Speed::Tier(tier.id.clone()));
            }
        }
        let slow = self.openrouter_batch_selected()
            || (self.on_openrouter()
                && models
                    .iter()
                    .any(|preset| preset.model.strip_suffix(":batch") == Some(model)));

        [
            slow.then_some(Speed::Slow),
            Some(Speed::Standard),
            fast,
            ultrafast,
        ]
        .into_iter()
        .flatten()
    }
}
