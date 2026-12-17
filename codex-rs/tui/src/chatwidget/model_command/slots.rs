//! Client-local slots hold model settings, never executable input. Each file is
//! replaced atomically so several TUIs can use different slots without lost writes.

use super::ChatWidget;
use super::ModelCommandArgs;
use super::resolve_model_settings;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openrouter::OpenRouterTransport;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use serde::Deserialize;
use serde::Serialize;
use std::fs::File;
use std::io::Read as _;
use std::io::{self};
use std::path::Path;
use tempfile::NamedTempFile;

#[derive(Clone, Copy)]
pub(crate) enum ModelSlotKey {
    Save(u8),
    Recall(u8),
}

impl ModelSlotKey {
    pub(crate) fn from_key(key: KeyEvent) -> Option<Self> {
        let KeyCode::Char(ch) = key.code else {
            return None;
        };
        let alt = KeyModifiers::ALT;
        let shifted = alt | KeyModifiers::SHIFT;
        if key.modifiers != alt && key.modifiers != shifted {
            return None;
        }
        match ch {
            '1'..='5' => {
                let n = ch as u8 - b'0';
                Some(if key.modifiers == shifted {
                    Self::Save(n)
                } else {
                    Self::Recall(n)
                })
            }
            // Legacy terminals send the US shifted glyph, sometimes without Shift.
            '!' => Some(Self::Save(1)),
            '@' => Some(Self::Save(2)),
            '#' => Some(Self::Save(3)),
            '$' => Some(Self::Save(4)),
            '%' => Some(Self::Save(5)),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct SavedModel {
    provider: String,
    model: String,
    effort: ReasoningEffort,
    speed: String,
    transport: Option<OpenRouterTransport>,
}

impl SavedModel {
    fn write(&self, directory: &Path, slot: u8) -> io::Result<()> {
        std::fs::create_dir_all(directory)?;
        let mut tmp = NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.persist(directory.join(slot.to_string()))?;
        Ok(())
    }
}

impl ChatWidget {
    pub(crate) fn handle_model_slot(&mut self, shortcut: ModelSlotKey, unavailable: bool) {
        if unavailable
            || self.blocks_direct_input
            || self.is_read_only_view()
            || self.active_side_conversation
        {
            self.add_error_message(
                "Model slots require a connected, writable conversation.".into(),
            );
        } else if (self.session_draft.is_some() && matches!(shortcut, ModelSlotKey::Recall(_))
            || !self.refuse_pending_account_operation())
            && let Err(error) = self.use_model_slot(shortcut)
        {
            self.add_error_message(error);
        }
    }

    fn use_model_slot(&mut self, shortcut: ModelSlotKey) -> Result<(), String> {
        let directory = self.local_settings.codex_home.join("model-slots");
        match shortcut {
            ModelSlotKey::Save(slot) => {
                let speed = self
                    .current_service_tier()
                    .filter(|id| *id != SERVICE_TIER_DEFAULT_REQUEST_VALUE)
                    .unwrap_or("standard")
                    .to_owned();
                let command = resolve_model_settings(
                    self,
                    &ModelCommandArgs {
                        model: Some(self.current_model().to_owned()),
                        effort: self
                            .current_reasoning_effort()
                            .map(|effort| effort.to_string()),
                        speed: Some(speed.clone()),
                    },
                )?;
                let saved = SavedModel {
                    provider: self.config.model_provider_id.clone(),
                    model: command.model,
                    effort: command.effort,
                    speed,
                    transport: self
                        .on_openrouter()
                        .then_some(self.config.openrouter_transport),
                };
                saved
                    .write(directory.as_path(), slot)
                    .map_err(|e| format!("Could not save model slot {slot}: {e}"))?;
                self.add_info_message(
                    format!(
                        "Saved {slot}: {} · {} · {}",
                        saved.model,
                        saved.effort,
                        if saved.transport == Some(OpenRouterTransport::Batch) {
                            "slow"
                        } else {
                            &saved.speed
                        }
                    ),
                    None,
                );
            }
            ModelSlotKey::Recall(slot) => {
                let file = File::open(directory.join(slot.to_string())).map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        format!("Model slot {slot} is empty. Alt+Shift+{slot} saves your current settings.")
                    } else {
                        format!("Could not read model slot {slot}: {error}")
                    }
                })?;
                let saved: SavedModel = serde_json::from_reader(file.take(64 * 1024))
                    .map_err(|e| format!("Could not read model slot {slot}: {e}"))?;
                if self.session_draft.is_some() {
                    self.resolve_draft_model(codex_app_server_protocol::DraftModel {
                        provider: saved.provider,
                        model: saved.model,
                        effort: Some(saved.effort),
                        service_tier: Some(if saved.speed == "standard" {
                            SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_owned()
                        } else {
                            saved.speed
                        }),
                        transport: saved.transport.unwrap_or_default(),
                    });
                    return Ok(());
                }
                if saved.provider != self.config.model_provider_id {
                    return Err(format!(
                        "Model slot {slot} uses {}; this conversation uses {}.",
                        saved.provider, self.config.model_provider_id
                    ));
                }
                let command = resolve_model_settings(
                    self,
                    &ModelCommandArgs {
                        model: Some(saved.model),
                        effort: Some(saved.effort.to_string()),
                        speed: Some(saved.speed),
                    },
                )?;
                if self.openrouter_speed_change_in_progress() {
                    return Err(
                        "Wait for the pending speed change before recalling a model slot.".into(),
                    );
                }
                self.cancel_pending_speed_shortcut();
                self.submit_model_selection(command, saved.transport);
            }
        }
        Ok(())
    }
}
