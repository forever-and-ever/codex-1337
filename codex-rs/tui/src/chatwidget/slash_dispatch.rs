//! Slash-command dispatch and local-recall handoff for `ChatWidget`.
//!
//! `ChatComposer` parses slash input and stages recognized command text for local
//! Up-arrow recall before returning an input result. This module owns the app-level
//! dispatch step and records the staged entry once the command has been handled, so
//! slash-command recall follows the same submitted-input rule as ordinary text.

use super::goal_command::GOAL_USAGE_HINT;
use super::*;
use crate::bottom_pane::prompt_args::parse_slash_name;
use crate::bottom_pane::prompt_args::slash_args_elements;
use crate::bottom_pane::slash_commands::BuiltinCommandFlags;
use crate::bottom_pane::slash_commands::ServiceTierCommand;
use crate::bottom_pane::slash_commands::SlashCommandItem;
use crate::bottom_pane::slash_commands::find_slash_command;
use crate::get_git_diff::get_git_diff;
use crate::goal_display::GOAL_USAGE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlashCommandDispatchSource {
    Live,
    Queued,
}

struct PreparedSlashCommandArgs {
    args: String,
    text_elements: Vec<TextElement>,
    pending_pastes: Vec<(String, String)>,
    local_images: Vec<LocalImageAttachment>,
    remote_image_urls: Vec<String>,
    mention_bindings: Vec<MentionBinding>,
    source: SlashCommandDispatchSource,
}

const SIDE_STARTING_CONTEXT_LABEL: &str = "Side starting...";
const SIDE_SLASH_COMMAND_UNAVAILABLE_HINT: &str =
    "Press Ctrl+C to return to the main thread first.";
const RAW_USAGE: &str = "Usage: /raw [on|off]";
const USAGE_CHATGPT_LOGIN_REQUIRED: &str = "Sign in with ChatGPT to use /usage.";

impl ChatWidget {
    fn request_session_fork(&mut self, argument: Option<crate::app_server_session::ForkArgument>) {
        self.app_event_tx
            .send(AppEvent::ForkCurrentSession { argument });
    }

    pub(crate) fn show_archive_confirmation(&mut self, warning: String) {
        self.bottom_pane.show_selection_view(SelectionViewParams {
            title: Some("Archive this session?".to_string()),
            subtitle: Some(warning),
            footer_hint: Some(standard_popup_hint_line()),
            items: vec![
                SelectionItem {
                    name: "No, don't archive".to_string(),
                    description: Some("Return to the current session".to_string()),
                    dismiss_on_select: true,
                    ..Default::default()
                },
                SelectionItem {
                    name: "Yes, archive".to_string(),
                    description: Some("Archive this session now".to_string()),
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::ArchiveCurrentThread);
                    })],
                    dismiss_on_select: true,
                    ..Default::default()
                },
            ],
            ..SelectionViewParams::confirmation()
        });
        self.request_redraw();
    }

    /// Dispatch a bare slash command and record its staged local-history entry.
    ///
    /// The composer stages history before returning `InputResult::Command`; this wrapper commits
    /// that staged entry after dispatch so slash-command recall follows the same "submitted input"
    /// rule as normal text.
    pub(super) fn handle_slash_command_dispatch(&mut self, cmd: SlashCommand) {
        if cmd == SlashCommand::Usage {
            self.request_usage(String::new());
            self.bottom_pane.record_pending_slash_command_history();
            return;
        }
        if self.defer_draft_command(cmd) {
            return;
        }
        self.dispatch_command(cmd);
        if cmd == SlashCommand::Goal {
            self.bottom_pane.drain_pending_submission_state();
        }
        self.bottom_pane.record_pending_slash_command_history();
    }

    pub(super) fn handle_service_tier_command_dispatch(&mut self, command: ServiceTierCommand) {
        if self.active_side_conversation {
            self.add_error_message(format!(
                "'/{}' is unavailable in side conversations. {SIDE_SLASH_COMMAND_UNAVAILABLE_HINT}",
                command.name
            ));
            self.bottom_pane.drain_pending_submission_state();
            self.bottom_pane.record_pending_slash_command_history();
            return;
        }
        self.picker_usage_mut().record_command(&command.name);
        self.toggle_service_tier_from_ui(command);
        self.bottom_pane.record_pending_slash_command_history();
    }

    /// Dispatch an inline slash command and record its staged local-history entry.
    ///
    /// Inline command arguments may later be prepared through the normal submission pipeline, but
    /// local command recall still tracks the original command invocation. Treating this wrapper as
    /// the only input-result entry point avoids double-recording commands with inline args.
    pub(super) fn handle_slash_command_with_args_dispatch(
        &mut self,
        cmd: SlashCommand,
        args: String,
        text_elements: Vec<TextElement>,
    ) {
        // TELOS(explicit-command-verbs): a typo cannot start a draft session.
        if match cmd {
            SlashCommand::Goal => self.reject_invalid_goal_command(&args),
            SlashCommand::ContextRole => self.reject_invalid_context_role_command(&args),
            _ => false,
        } {
            return;
        }
        if cmd == SlashCommand::Usage {
            // The account reply does not own whatever the user types next.
            if let Some((args, _)) = self.prepare_live_inline_args(args, text_elements) {
                self.request_usage(args);
                self.bottom_pane.drain_pending_submission_state();
                self.bottom_pane.record_pending_slash_command_history();
            }
            return;
        }
        if self.defer_draft_command(cmd) {
            return;
        }
        self.dispatch_command_with_args(cmd, args, text_elements);
        self.bottom_pane.record_pending_slash_command_history();
    }

    /// Re-anchor the local daemon's sandbox at the session cwd. A profile ID
    /// cannot carry extra runtime roots or permissions from a remote executor.
    pub(super) fn local_workspace_permissions(
        &self,
    ) -> Option<&crate::legacy_core::config::Permissions> {
        if !self.remote_connection.as_ref()?.is_local_daemon {
            return None;
        }
        let matches_workspace = match &self.primary_environment_cwd {
            // History and inferred sessions can borrow another thread's settings.
            Some(primary) => {
                self.thread_settings_confirmed
                    && !self.read_only_history
                    && primary.is_sole_environment()
                    && primary.is_server_local()
                    && primary.cwd_is_only_root
                    && primary.path == self.session_cwd().inferred_native_path_string()
            }
            // Before thread creation, the TUI only has the startup workspace.
            None => {
                self.thread_id().is_none()
                    && self.session_workspace_roots() == std::slice::from_ref(self.session_cwd())
            }
        };
        // command/exec can reload a profile by ID, but cannot replay the
        // permission definitions that thread/start received from CLI flags.
        if !matches_workspace
            || self
                .config
                .config_layer_stack
                .layers_high_to_low()
                .any(|layer| {
                    matches!(layer.name, codex_config::ConfigLayerSource::SessionFlags)
                        && ["permissions", "sandbox_workspace_write", "network"]
                            .iter()
                            .any(|key| layer.config.get(*key).is_some())
                })
        {
            return None;
        }
        Some(&self.config.permissions)
    }

    pub(crate) fn diff_permission_profile(&self) -> Option<String> {
        self.local_workspace_permissions()?
            .active_permission_profile()
            .map(|profile| profile.id)
    }

    fn apply_plan_slash_command(&mut self) -> bool {
        if !self.collaboration_modes_enabled() {
            self.add_info_message(
                "Collaboration modes are disabled.".to_string(),
                Some("Enable collaboration modes to use /plan.".to_string()),
            );
            return false;
        }
        if let Some(mask) = collaboration_modes::plan_mask(self.model_catalog.as_ref()) {
            self.set_collaboration_mask_from_user_action(mask);
            true
        } else {
            self.add_info_message(
                "Plan mode unavailable right now.".to_string(),
                /*hint*/ None,
            );
            false
        }
    }

    fn request_side_conversation(
        &mut self,
        parent_thread_id: ThreadId,
        user_message: Option<UserMessage>,
    ) {
        self.set_side_conversation_context_label(Some(SIDE_STARTING_CONTEXT_LABEL.to_string()));
        self.request_redraw();
        self.app_event_tx.send(AppEvent::StartSide {
            parent_thread_id,
            mode: if user_message.is_some() {
                crate::app_event::SideStartMode::New
            } else {
                crate::app_event::SideStartMode::Reuse
            },
            user_message,
        });
    }

    pub(crate) fn sidebar_chooser_available(&self) -> bool {
        !self.review.is_review_mode && !self.is_external_writer_view()
    }

    fn request_empty_side_conversation(&mut self) {
        let Some(parent_thread_id) = self.thread_id else {
            self.add_error_message("'/btw' is unavailable before the session starts.".to_string());
            return;
        };

        self.request_side_conversation(parent_thread_id, /*user_message*/ None);
    }

    fn emit_raw_output_mode_changed(&self, enabled: bool) {
        self.app_event_tx
            .send(AppEvent::RawOutputModeChanged { enabled });
    }

    fn slash_command_blocked_by_active_task(
        &self,
        cmd: SlashCommand,
        source: SlashCommandDispatchSource,
    ) -> bool {
        let blocked_during_task = !cmd.available_during_task()
            || (cmd == SlashCommand::Fork
                && (!self.is_agent_turn_running() || self.review.is_review_mode));
        (blocked_during_task
            && (self.turn_lifecycle.agent_turn_running
                || self.review.is_review_mode
                || self.pending_image_submission.is_some()
                || (self.bottom_pane.is_task_running()
                    && (self.mcp_startup_status.is_none() || self.input_queue.turn.is_pending()))))
            || (matches!(cmd, SlashCommand::Resume | SlashCommand::Cd)
                && (self.input_queue.turn.is_pending() || self.turn_lifecycle.agent_turn_running))
            || (cmd == SlashCommand::Export && self.input_queue_frontend.suppress_queue_autosend)
            || (cmd == SlashCommand::Review
                && source == SlashCommandDispatchSource::Live
                && (self.is_user_turn_pending_or_running()
                    || self.input_queue.has_queued_follow_up_messages()))
    }

    pub(crate) fn dispatch_command(&mut self, cmd: SlashCommand) {
        self.dispatch_command_from_source(cmd, SlashCommandDispatchSource::Live);
    }

    fn dispatch_command_from_source(
        &mut self,
        cmd: SlashCommand,
        source: SlashCommandDispatchSource,
    ) {
        if matches!(
            cmd,
            SlashCommand::Account
                | SlashCommand::Model
                | SlashCommand::Usage
                | SlashCommand::AutoReset
                | SlashCommand::Reserve
                | SlashCommand::Logout
        ) && !(self.session_draft.is_some()
            && matches!(cmd, SlashCommand::Model | SlashCommand::Account))
            && self.refuse_pending_account_operation()
        {
            return;
        }
        if matches!(cmd, SlashCommand::Farm | SlashCommand::FarmFresh) {
            self.dispatch_farm(cmd);
            return;
        }
        if !self.ensure_slash_command_allowed_in_side_conversation(cmd) {
            return;
        }
        if !self.ensure_side_command_allowed_outside_review(cmd) {
            return;
        }
        if self.slash_command_blocked_by_active_task(cmd, source) {
            let message = format!(
                "'/{}' is disabled while a task is in progress.",
                cmd.command()
            );
            self.add_to_history(history_cell::new_error_event(message));
            // Retain attachments when the composer has deferred consuming the draft.
            if self.bottom_pane.composer_text().is_empty() {
                self.bottom_pane.drain_pending_submission_state();
            }
            self.request_redraw();
            return;
        }

        if cmd == SlashCommand::Yolo {
            self.dispatch_yolo("", source);
            return;
        }

        // Bare /cd delegates to the inline argument dispatcher.
        if cmd != SlashCommand::Cd {
            self.picker_usage_mut().record_command(cmd.command());
        }
        if source == SlashCommandDispatchSource::Live && cmd.requires_dispatch_validation() {
            self.bottom_pane
                .set_composer_text(String::new(), Vec::new(), Vec::new());
            self.bottom_pane.drain_pending_submission_state();
        }

        match cmd {
            SlashCommand::Comms => self.dispatch_comms(""),
            SlashCommand::Context => {
                if let Some(thread_id) = self.thread_id {
                    self.app_event_tx
                        .send(AppEvent::ContextInventory { thread_id });
                }
            }
            SlashCommand::ContextRole => self.dispatch_context_role(""),
            SlashCommand::Daybreak => {
                if !self.daybreak_enabled {
                    if !self.config.features.enabled(Feature::CliDaybreak) {
                        return;
                    }
                    if !self.daybreak_account_eligible() {
                        self.add_error_message("Daybreak requires the OpenAI provider with either ChatGPT sign-in or an API key with Daybreak support enabled.".into());
                        return;
                    }
                    if !crate::daybreak::available(self.model_catalog.models()) {
                        if crate::daybreak::availability(self.model_catalog.models()) == Some(false)
                        {
                            self.add_info_message(
                                "Daybreak is not available for this account. Apply at https://openai.com/form/enterprise-trusted-access-for-cyber/. Learn more at https://help.openai.com/en/articles/20001326.".into(),
                                /*hint*/ None,
                            );
                        } else {
                            self.add_error_message("Daybreak availability could not be determined from the connected host's model catalog.".into());
                        }
                        return;
                    }
                }
                let Some(thread_id) = self.thread_id else {
                    self.add_error_message(
                        "Daybreak is unavailable until the thread starts.".into(),
                    );
                    return;
                };
                self.app_event_tx.send(AppEvent::PersistDaybreakSelection {
                    thread_id,
                    enabled: !self.daybreak_enabled,
                });
            }
            SlashCommand::Farm | SlashCommand::FarmFresh => unreachable!("handled above"),
            SlashCommand::Jira => self.app_event_tx.send(AppEvent::OpenJira),
            SlashCommand::New => {
                self.app_event_tx.send(AppEvent::NewSession { name: None });
            }
            SlashCommand::Archive => {
                if self.active_side_conversation {
                    if let Some(target) = self.thread_id {
                        self.app_event_tx.send(AppEvent::RequestSideArchive(target));
                    }
                    return;
                }
                let warning = if self.bottom_pane.is_task_running() {
                    "This will stop the current turn and archive the session."
                } else {
                    "Are you sure? This will archive the current session"
                };
                self.show_archive_confirmation(warning.to_string());
            }
            SlashCommand::Delete => {
                self.bottom_pane.show_selection_view(SelectionViewParams {
                    title: Some("Delete this session?".to_string()),
                    subtitle: Some(
                        "Also deletes subagents and saved side chats. Cannot be undone."
                            .to_string(),
                    ),
                    footer_hint: Some(standard_popup_hint_line()),
                    items: vec![
                        SelectionItem {
                            name: "No, keep this session".to_string(),
                            description: Some("Return to the current session".to_string()),
                            dismiss_on_select: true,
                            ..Default::default()
                        },
                        SelectionItem {
                            name: "Yes, delete and return to command center".to_string(),
                            description: Some("Permanently delete this session now".to_string()),
                            actions: vec![Box::new(|tx| {
                                tx.send(AppEvent::DeleteCurrentThread);
                            })],
                            dismiss_on_select: true,
                            ..Default::default()
                        },
                    ],
                    ..SelectionViewParams::confirmation()
                });
                self.request_redraw();
            }
            SlashCommand::Clear => {
                self.app_event_tx.send(AppEvent::ClearUi { name: None });
            }
            SlashCommand::Resume => {
                self.app_event_tx.send(AppEvent::OpenResumePicker);
            }
            SlashCommand::Fork => {
                self.request_session_fork(None);
            }
            SlashCommand::App => {
                let Some(thread_id) = self.thread_id else {
                    self.add_error_message(
                        "Session is still starting; try /app again in a moment.".to_string(),
                    );
                    return;
                };
                self.app_event_tx
                    .send(AppEvent::OpenDesktopThread { thread_id });
            }
            SlashCommand::Compact => {
                if self.blocks_direct_input {
                    self.add_error_message(PARENT_OWNED_INPUT_MESSAGE.to_string());
                    return;
                }
                self.clear_token_usage();
                if !self.bottom_pane.is_task_running() {
                    self.bottom_pane.set_task_running(/*running*/ true);
                }
                self.bottom_pane.ensure_status_indicator();
                self.set_status(
                    compaction::COMPACTION_HEADER.to_string(),
                    Some(compaction::COMPACTION_DETAILS.to_string()),
                    StatusDetailsCapitalization::Preserve,
                    STATUS_DETAILS_DEFAULT_MAX_LINES,
                );
                self.input_queue.turn = input_queue::UserTurnInput::AwaitingStart(
                    input_queue::PendingTurnStart::Operation,
                );
                self.app_event_tx.compact();
            }
            SlashCommand::Slow => self.openrouter_slow(""),
            SlashCommand::Alarms => self.open_alarms(),
            SlashCommand::Recap => {
                let Some(thread_id) = self.thread_id else {
                    self.add_error_message(
                        "Session is still starting; try /recap again in a moment.".to_string(),
                    );
                    return;
                };
                self.app_event_tx
                    .send(AppEvent::GenerateRecap { thread_id });
            }
            SlashCommand::Review => {
                self.open_review_popup();
                if self.mcp_startup_status.is_some() {
                    self.defer_input_until_settings_applied();
                }
            }
            SlashCommand::Rename => {
                self.session_telemetry
                    .counter("codex.thread.rename", /*inc*/ 1, &[]);
                self.show_rename_prompt();
            }
            SlashCommand::Model => {
                self.open_model_popup();
                self.defer_input_until_settings_applied();
            }
            SlashCommand::Effort => {
                self.open_effort_popup();
                self.defer_input_until_settings_applied();
            }
            SlashCommand::Account => {
                if let Some(thread_id) = self.thread_id {
                    self.app_event_tx
                        .send(AppEvent::OpenAccountPicker { thread_id });
                } else if self.session_draft.is_some() {
                    self.app_event_tx.send(AppEvent::ProviderModel(
                        crate::app::ProviderModelEvent::DraftAccounts,
                    ));
                } else {
                    self.add_error_message(
                        "Session is still starting; try /account again shortly.".to_string(),
                    );
                }
            }
            SlashCommand::Presets => {
                self.open_quick_dial_menu();
            }
            SlashCommand::Plan => {
                self.apply_plan_slash_command();
            }
            SlashCommand::Pins => self
                .app_event_tx
                .send(AppEvent::Pins(crate::app::pins::Event::Open)),
            SlashCommand::PlanReview => self.request_plan_review(),
            SlashCommand::Goal => {
                if !self.config.features.enabled(Feature::Goals) {
                    return;
                }
                if let Some(thread_id) = self.thread_id {
                    self.app_event_tx
                        .send(AppEvent::OpenThreadGoalMenu { thread_id });
                    self.append_message_history_entry("/goal".to_string());
                } else {
                    self.add_info_message(
                        GOAL_USAGE.to_string(),
                        Some(GOAL_USAGE_HINT.to_string()),
                    );
                }
            }
            SlashCommand::Voice => {
                self.app_event_tx.send(AppEvent::VoiceControl {
                    thread_id: self.thread_id(),
                    control: crate::app_event::VoiceControl::Toggle,
                });
            }
            SlashCommand::Btw => {
                self.request_empty_side_conversation();
            }
            SlashCommand::Agents => {
                self.app_event_tx.send(AppEvent::OpenAgentsOverview);
            }
            SlashCommand::MultiAgents => {
                self.app_event_tx.send(AppEvent::OpenAgentPicker);
            }
            SlashCommand::Yolo => unreachable!("handled above"),
            SlashCommand::Permissions => {
                // Hold queued prompts while the app checks whether it can open the menu.
                self.set_queue_autosend_suppressed(/*suppressed*/ true);
                if !self.begin_permission_popup() {
                    self.add_error_message("A permission selection is already pending.".into());
                    return;
                }
                self.app_event_tx.send(AppEvent::OpenPermissionsPopup);
            }
            SlashCommand::Vim => {
                self.toggle_vim_mode_and_notify();
            }
            SlashCommand::Keymap => {
                self.open_keymap_picker();
            }
            SlashCommand::ElevateSandbox => {
                #[cfg(target_os = "windows")]
                {
                    if !self.builtin_command_flags().allow_elevate_sandbox {
                        // This command should not be visible/recognized outside degraded mode,
                        // but guard anyway in case something dispatches it directly.
                        return;
                    }

                    let Some(preset) = builtin_approval_presets()
                        .into_iter()
                        .find(|preset| preset.id == "auto")
                    else {
                        // Avoid panicking in interactive UI; treat this as a recoverable
                        // internal error.
                        self.add_error_message(
                            "Internal error: missing the 'auto' approval preset.".to_string(),
                        );
                        return;
                    };

                    if let Err(err) = self
                        .config
                        .permissions
                        .approval_policy
                        .can_set(&preset.approval)
                    {
                        self.add_error_message(err.to_string());
                        return;
                    }

                    self.session_telemetry.counter(
                        "codex.windows_sandbox.setup_elevated_sandbox_command",
                        /*inc*/ 1,
                        &[],
                    );
                    self.app_event_tx
                        .send(AppEvent::BeginWindowsSandboxElevatedSetup {
                            preset,
                            profile_selection: None,
                        });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = &self.session_telemetry;
                    // Not supported; on non-Windows this command should never be reachable.
                }
            }
            SlashCommand::Experimental => {
                self.open_experimental_popup();
            }
            SlashCommand::AutoReview => {
                self.open_auto_review_denials_popup();
            }
            SlashCommand::Memories => {
                self.open_memories_popup();
            }
            SlashCommand::Quit => {
                self.request_quit_without_confirmation();
            }
            SlashCommand::Logout => {
                self.app_event_tx.send(AppEvent::Logout);
            }
            SlashCommand::Copy => {
                self.show_copy_picker();
            }
            SlashCommand::Export => {
                self.show_transcript_export_popup();
            }
            SlashCommand::Raw => {
                let enabled = self.toggle_raw_output_mode_and_notify();
                self.emit_raw_output_mode_changed(enabled);
            }
            SlashCommand::Diff => {
                let tx = self.app_event_tx.clone();
                let runner = self.workspace_command_runner.clone();
                let cwd = self.session_cwd().clone();
                let permissions = self.diff_permission_profile();
                tokio::spawn(async move {
                    let text = match runner {
                        Some(runner) => {
                            match get_git_diff(
                                runner.as_ref(),
                                &cwd.to_path_buf(),
                                permissions.as_deref(),
                            )
                            .await
                            {
                                Ok((true, diff_text)) => diff_text,
                                Ok((false, _)) => {
                                    "`/diff` — _not inside a git repository_".to_string()
                                }
                                Err(error) => format!("Failed to compute diff: {error}"),
                            }
                        }
                        None => "Failed to compute diff: workspace command runner unavailable"
                            .to_string(),
                    };
                    tx.send(AppEvent::DiffResult(cwd, text));
                });
            }
            SlashCommand::Skills => {
                self.open_skills_menu();
            }
            SlashCommand::Hooks => {
                self.add_hooks_output();
            }
            SlashCommand::Reload => self.app_event_tx.send(AppEvent::ReloadUi),
            SlashCommand::Warnings => self.app_event_tx.send(AppEvent::OpenWarnings),
            SlashCommand::Status => {
                if self.refresh_openrouter_status(crate::openrouter::StatusRefresh::Show)
                    || self.request_status_with_claude_quota()
                {
                    return;
                }
                let quota_request = self
                    .should_prefetch_rate_limits()
                    .then(super::status_controls::next_status_request_id);
                self.show_status(quota_request);
                if let Some(request_id) = quota_request {
                    self.app_event_tx.send(AppEvent::RefreshRateLimits {
                        origin: RateLimitRefreshOrigin::StatusCommand { request_id },
                    });
                }
            }
            SlashCommand::Cd => {
                self.dispatch_command_with_args(SlashCommand::Cd, "~".to_string(), Vec::new());
            }
            SlashCommand::Pwd => {
                self.add_info_message(
                    self.directory_display(working_directory::DirectoryDisplay::Full),
                    /*hint*/ None,
                );
            }
            SlashCommand::Usage => self.show_usage(""),
            SlashCommand::Reserve => self.request_weekly_reserve(""),
            SlashCommand::AutoReset => self.request_auto_reset(),
            SlashCommand::DebugConfig => {
                self.add_debug_config_output();
            }
            SlashCommand::Title => {
                self.open_terminal_title_setup();
            }
            SlashCommand::Statusline => {
                self.open_status_line_setup();
            }
            SlashCommand::Config => {
                self.config_panel_reasoning_summary = None;
                self.open_config_panel();
                self.app_event_tx
                    .send(AppEvent::RefreshConfigReasoningSummary);
            }
            SlashCommand::Theme => {
                self.open_theme_picker();
            }
            SlashCommand::Shimmer => {
                let picker = crate::shimmers::picker(
                    self.frame_requester.clone(),
                    crate::motion::MotionMode::from_animations_enabled(
                        self.local_settings.tui.animations,
                    ),
                    &self.bottom_pane.list_keymap(),
                );
                self.bottom_pane.show_selection_view(picker);
            }
            SlashCommand::Ps => {
                self.open_processes();
            }
            SlashCommand::Stop => {
                self.clean_background_terminals();
            }
            SlashCommand::Mcp => {
                self.add_mcp_output(McpServerStatusDetail::ToolsAndAuthOnly);
            }
            SlashCommand::Apps => {
                self.add_connectors_output();
            }
            SlashCommand::Plugins => {
                self.add_plugins_output();
            }
            SlashCommand::Rollout => {
                if let Some(path) = self.rollout_path() {
                    self.add_info_message(
                        format!("Current rollout path: {}", path.display()),
                        /*hint*/ None,
                    );
                } else {
                    self.add_info_message(
                        "Rollout path is not available yet.".to_string(),
                        /*hint*/ None,
                    );
                }
            }
            SlashCommand::TestApproval => {
                use std::collections::HashMap;

                use crate::approval_events::ApplyPatchApprovalRequestEvent;
                use crate::diff_model::FileChange;

                self.on_apply_patch_approval_request(
                    AppServerRequestId::String("test-approval".into()),
                    ApplyPatchApprovalRequestEvent {
                        call_id: "1".to_string(),
                        turn_id: "turn-1".to_string(),
                        changes: HashMap::from([
                            (
                                PathBuf::from("/tmp/test.txt"),
                                FileChange::Add {
                                    content: "test".to_string(),
                                },
                            ),
                            (
                                PathBuf::from("/tmp/test2.txt"),
                                FileChange::Update {
                                    unified_diff: "+test\n-test2".to_string(),
                                    move_path: None,
                                },
                            ),
                        ]),
                        reason: None,
                        grant_root: Some(PathBuf::from("/tmp")),
                    },
                );
            }
        }
    }

    /// Run an inline slash command.
    ///
    /// Branches that prepare arguments should pass `record_history: false` to the composer because
    /// the staged slash-command entry is the recall record; using the normal submission-history
    /// path as well would make a single command appear twice during Up-arrow navigation.
    pub(super) fn dispatch_command_with_args(
        &mut self,
        cmd: SlashCommand,
        args: String,
        text_elements: Vec<TextElement>,
    ) {
        if matches!(cmd, SlashCommand::Farm | SlashCommand::FarmFresh) {
            self.dispatch_farm(cmd);
            return;
        }
        if !self.ensure_slash_command_allowed_in_side_conversation(cmd) {
            return;
        }
        if !self.ensure_side_command_allowed_outside_review(cmd) {
            return;
        }
        if cmd == SlashCommand::Yolo {
            self.dispatch_yolo(&args, SlashCommandDispatchSource::Live);
            return;
        }
        if !cmd.supports_inline_args() {
            self.dispatch_command(cmd);
            return;
        }
        if self.slash_command_blocked_by_active_task(cmd, SlashCommandDispatchSource::Live) {
            let message = format!(
                "'/{}' is disabled while a task is in progress.",
                cmd.command()
            );
            self.add_to_history(history_cell::new_error_event(message));
            self.request_redraw();
            return;
        }

        let trimmed = args.trim();
        if trimmed.is_empty() {
            self.dispatch_command(cmd);
            return;
        }

        if cmd == SlashCommand::Goal {
            if !self.bottom_pane.image_pastes_ready() {
                return;
            }
            self.dispatch_prepared_command_with_args(
                cmd,
                PreparedSlashCommandArgs {
                    args,
                    text_elements,
                    pending_pastes: self.bottom_pane.composer_pending_pastes(),
                    local_images: self.bottom_pane.composer_local_images().to_vec(),
                    remote_image_urls: self.bottom_pane.remote_image_urls(),
                    mention_bindings: Vec::new(),
                    source: SlashCommandDispatchSource::Live,
                },
            );
            return;
        }

        let Some((prepared_args, prepared_elements)) =
            self.prepare_live_inline_args(args, text_elements)
        else {
            return;
        };
        self.dispatch_prepared_command_with_args(
            cmd,
            PreparedSlashCommandArgs {
                args: prepared_args,
                text_elements: prepared_elements,
                pending_pastes: Vec::new(),
                local_images: Vec::new(),
                remote_image_urls: Vec::new(),
                mention_bindings: Vec::new(),
                source: SlashCommandDispatchSource::Live,
            },
        );
    }

    fn prepare_live_inline_args(
        &mut self,
        args: String,
        text_elements: Vec<TextElement>,
    ) -> Option<(String, Vec<TextElement>)> {
        if self.bottom_pane.composer_text().is_empty() {
            Some((args, text_elements))
        } else {
            self.bottom_pane
                .prepare_inline_args_submission(/*record_history*/ false)
        }
    }

    pub(super) fn clear_live_goal_submission(&mut self) {
        self.bottom_pane
            .set_composer_text(String::new(), Vec::new(), Vec::new());
        self.bottom_pane.set_composer_pending_pastes(Vec::new());
        self.bottom_pane.drain_pending_submission_state();
        if self.bottom_pane.composer_is_vim_enabled() {
            self.bottom_pane.enable_vim_in_insert_mode();
        }
    }

    fn prepared_inline_user_message(
        &mut self,
        args: String,
        text_elements: Vec<TextElement>,
        mut local_images: Vec<LocalImageAttachment>,
        mut remote_image_urls: Vec<String>,
        mut mention_bindings: Vec<MentionBinding>,
        source: SlashCommandDispatchSource,
    ) -> UserMessage {
        if source == SlashCommandDispatchSource::Live {
            local_images = self
                .bottom_pane
                .take_recent_submission_images_with_placeholders();
            remote_image_urls = self.take_remote_image_urls();
            mention_bindings = self.bottom_pane.take_recent_submission_mention_bindings();
        }
        UserMessage {
            text: args,
            local_images,
            remote_image_urls,
            text_elements,
            mention_bindings,
        }
    }

    fn dispatch_prepared_command_with_args(
        &mut self,
        cmd: SlashCommand,
        prepared: PreparedSlashCommandArgs,
    ) {
        if matches!(
            cmd,
            SlashCommand::Account
                | SlashCommand::Model
                | SlashCommand::Usage
                | SlashCommand::AutoReset
                | SlashCommand::Reserve
                | SlashCommand::Logout
        ) && !(self.session_draft.is_some()
            && matches!(cmd, SlashCommand::Model | SlashCommand::Account))
            && self.refuse_pending_account_operation()
        {
            return;
        }
        let PreparedSlashCommandArgs {
            args,
            text_elements,
            pending_pastes,
            local_images,
            remote_image_urls,
            mention_bindings,
            source,
        } = prepared;
        let trimmed = args.trim();
        if trimmed.is_empty() {
            self.dispatch_command_from_source(cmd, source);
            return;
        }
        self.picker_usage_mut().record_command(cmd.command());
        match cmd {
            SlashCommand::Yolo => self.dispatch_yolo(trimmed, source),
            SlashCommand::Slow => self.openrouter_slow(trimmed),
            SlashCommand::Comms => self.dispatch_comms(trimmed),
            SlashCommand::ContextRole => self.dispatch_context_role(trimmed),
            SlashCommand::Account => {
                if let Some(provider) = self.draft_provider() {
                    self.app_event_tx.send(AppEvent::ProviderModel(
                        crate::app::ProviderModelEvent::DraftLogin {
                            provider,
                            id: trimmed.to_owned(),
                        },
                    ));
                } else if let Some(thread_id) = self.thread_id {
                    self.app_event_tx.send(AppEvent::SelectAccount {
                        thread_id,
                        account_id: trimmed.to_owned(),
                        provider: if trimmed.starts_with("codex-account-") {
                            codex_app_server_protocol::AccountProvider::ClaudeSubscription
                        } else {
                            codex_app_server_protocol::AccountProvider::Openai
                        },
                    });
                } else {
                    self.add_error_message(
                        "Session is still starting; try /account again shortly.".to_string(),
                    );
                }
            }
            SlashCommand::Export if trimmed.is_empty() => self.show_transcript_export_popup(),
            SlashCommand::Model if !trimmed.is_empty() => {
                self.handle_model_command_args(trimmed);
                self.app_event_tx.send(AppEvent::SettingsSelectionClosed);
            }
            SlashCommand::Title => {
                self.handle_terminal_title_command_args(trimmed);
                self.app_event_tx.send(AppEvent::SettingsSelectionClosed);
            }
            SlashCommand::Statusline => {
                self.handle_status_line_command_args(trimmed);
                self.app_event_tx.send(AppEvent::SettingsSelectionClosed);
            }
            SlashCommand::Permissions => {
                self.set_queue_autosend_suppressed(/*suppressed*/ true);
                self.app_event_tx.send(AppEvent::ResolvePermissionProfile {
                    profile_id: trimmed.to_string(),
                });
            }
            SlashCommand::Export => {
                self.set_queue_autosend_suppressed(/*suppressed*/ true);
                self.app_event_tx.send(AppEvent::ExportTranscript {
                    destination: crate::app_event::TranscriptExportDestination::File(
                        PathBuf::from(trimmed),
                    ),
                });
            }
            SlashCommand::Cd => self.request_working_directory_change(trimmed),
            SlashCommand::Pwd => {
                self.add_error_message("Usage: /pwd".to_string());
            }
            SlashCommand::Usage => self.show_usage(trimmed),
            SlashCommand::Reserve => self.request_weekly_reserve(trimmed),
            SlashCommand::Voice => match trimmed.to_ascii_lowercase().as_str() {
                "settings" => self.app_event_tx.send(AppEvent::OpenRealtimeSettings),
                "mute" => self.app_event_tx.send(AppEvent::VoiceControl {
                    thread_id: self.thread_id(),
                    control: crate::app_event::VoiceControl::Mute,
                }),
                "stop" => self.app_event_tx.send(AppEvent::VoiceControl {
                    thread_id: self.thread_id(),
                    control: crate::app_event::VoiceControl::Stop,
                }),
                _ => self.add_error_message("Usage: /voice [settings|mute|stop]".to_string()),
            },
            SlashCommand::Mcp => {
                if trimmed.eq_ignore_ascii_case("verbose") {
                    self.add_mcp_output(McpServerStatusDetail::Full);
                } else if let Some((command, name)) = trimmed.split_once(' ')
                    && command.eq_ignore_ascii_case("login")
                    && !name.trim().is_empty()
                {
                    if let Some(thread_id) = self.thread_id {
                        // Keep the old name-only syntax intact, including spaces and quotes.
                        let (name, environment_id) = if name.split_whitespace().any(|word| {
                            word == "--environment" || word.starts_with("--environment=")
                        }) {
                            let args = match super::slash_command_args::parse_settings(
                                name,
                                SlashCommand::Mcp,
                            ) {
                                Ok(args) => args,
                                Err(error) => {
                                    self.add_error_message(error);
                                    return;
                                }
                            };
                            if args.positionals.is_empty() {
                                self.add_error_message(
                                    "Usage: /mcp login <name> [--environment <id>]".to_string(),
                                );
                                return;
                            }
                            (
                                args.positionals.join(" "),
                                args.value("--environment").map(str::to_owned),
                            )
                        } else {
                            (name.trim().to_string(), None)
                        };
                        self.app_event_tx.send(AppEvent::StartMcpLogin {
                            name,
                            environment_id,
                            thread_id,
                        });
                    } else {
                        self.add_error_message(
                            "MCP sign-in requires an active session.".to_string(),
                        );
                    }
                } else {
                    self.add_error_message(
                        "Usage: /mcp [verbose | login <name> [--environment <id>]]".to_string(),
                    );
                }
            }
            SlashCommand::Keymap => match trimmed.to_ascii_lowercase().as_str() {
                "" => self.open_keymap_picker(),
                "debug" => {
                    match crate::keymap::RuntimeKeymap::for_session(
                        &self.local_settings.tui.keymap,
                        self.local_settings.workspace_enabled(self.config_ref()),
                    ) {
                        Ok(runtime_keymap) => self.open_keymap_debug(&runtime_keymap),
                        Err(err) => {
                            self.add_error_message(format!(
                                "Invalid `tui.keymap` configuration: {err}"
                            ));
                        }
                    }
                }
                _ => self.add_error_message("Usage: /keymap [debug]".to_string()),
            },
            SlashCommand::Raw => match trimmed.to_ascii_lowercase().as_str() {
                "on" => {
                    self.set_raw_output_mode_and_notify(/*enabled*/ true);
                    self.emit_raw_output_mode_changed(/*enabled*/ true);
                }
                "off" => {
                    self.set_raw_output_mode_and_notify(/*enabled*/ false);
                    self.emit_raw_output_mode_changed(/*enabled*/ false);
                }
                _ => self.add_error_message(RAW_USAGE.to_string()),
            },
            SlashCommand::Rename if !trimmed.is_empty() => {
                if !self.ensure_thread_rename_allowed() {
                    return;
                }
                self.session_telemetry
                    .counter("codex.thread.rename", /*inc*/ 1, &[]);
                let Some(name) = normalize_thread_name(&args) else {
                    self.add_error_message("Thread name cannot be empty.".to_string());
                    return;
                };
                if self.session_draft.is_some() {
                    self.draft_context.name = Some(name);
                    self.refresh_status_line();
                } else {
                    self.app_event_tx.set_thread_name(name);
                }
            }
            SlashCommand::New if !trimmed.is_empty() => {
                self.app_event_tx.send(AppEvent::NewSession {
                    name: Some(trimmed.to_string()),
                });
            }
            SlashCommand::Clear if !trimmed.is_empty() => {
                self.app_event_tx.send(AppEvent::ClearUi {
                    name: Some(trimmed.to_string()),
                });
            }
            SlashCommand::Fork if !trimmed.is_empty() => {
                let argument = if trimmed == "--name" {
                    self.add_error_message("Usage: /fork --name NAME".to_string());
                    return;
                } else if let Some(name) = trimmed
                    .strip_prefix("--name")
                    .and_then(|rest| rest.strip_prefix(char::is_whitespace))
                {
                    crate::app_server_session::ForkArgument::named(name.trim().to_string())
                } else {
                    crate::app_server_session::ForkArgument::Reason(trimmed.to_string())
                };
                self.request_session_fork(Some(argument));
            }
            SlashCommand::Plan if !trimmed.is_empty() => {
                let plan_available = self.apply_plan_slash_command();
                let mut user_message = self.prepared_inline_user_message(
                    args,
                    text_elements,
                    local_images,
                    remote_image_urls,
                    mention_bindings,
                    source,
                );
                if !plan_available
                    || !self.is_session_configured()
                    || self.current_model().trim().is_empty()
                    || (!self.current_model_supports_images()
                        && (!user_message.local_images.is_empty()
                            || !user_message.remote_image_urls.is_empty()))
                {
                    const PLAN_PREFIX: &str = "/plan ";
                    user_message.text.insert_str(0, PLAN_PREFIX);
                    for element in &mut user_message.text_elements {
                        element.byte_range.start += PLAN_PREFIX.len();
                        element.byte_range.end += PLAN_PREFIX.len();
                    }
                }
                if !plan_available {
                    self.restore_user_message_to_composer(user_message);
                    return;
                }
                if self.is_session_configured() {
                    self.reasoning_buffer.clear();
                    self.reasoning_header = None;
                    self.reasoning_summary_parts.clear();
                    self.set_status_header(String::from("Working"));
                    self.submit_user_message_with_shell_escape_policy(
                        user_message,
                        ShellEscapePolicy::Disallow,
                    );
                } else {
                    self.queue_user_message_with_options(
                        user_message,
                        QueuedInputAction::ParseSlash,
                        Vec::new(),
                    );
                }
            }
            SlashCommand::Goal if !trimmed.is_empty() => {
                // TELOS(explicit-command-verbs): unknown verbs never become objectives.
                self.dispatch_goal_command(
                    &args,
                    &text_elements,
                    pending_pastes,
                    local_images,
                    remote_image_urls,
                    source,
                );
            }
            SlashCommand::Btw if !trimmed.is_empty() => {
                let Some(parent_thread_id) = self.thread_id else {
                    let command = cmd.command();
                    self.add_error_message(format!(
                        "'/{command}' is unavailable before the session starts."
                    ));
                    return;
                };
                let user_message = self.prepared_inline_user_message(
                    args,
                    text_elements,
                    local_images,
                    remote_image_urls,
                    mention_bindings,
                    source,
                );
                self.request_side_conversation(parent_thread_id, Some(user_message));
            }
            SlashCommand::Review if !trimmed.is_empty() => {
                self.submit_op(AppCommand::review(ReviewTarget::Custom {
                    instructions: args,
                }));
            }
            SlashCommand::Resume if !trimmed.is_empty() => {
                self.app_event_tx
                    .send(AppEvent::ResumeSessionByIdOrName(args));
            }
            _ => self.dispatch_command_from_source(cmd, source),
        }
        if source == SlashCommandDispatchSource::Live && cmd != SlashCommand::Goal {
            self.bottom_pane.drain_pending_submission_state();
        }
    }

    pub(super) fn submit_queued_slash_prompt(
        &mut self,
        queued_message: QueuedUserMessage,
    ) -> QueueDrain {
        let QueuedUserMessage {
            user_message,
            pending_pastes,
            ..
        } = queued_message;
        let UserMessage {
            text,
            local_images,
            remote_image_urls,
            text_elements,
            mention_bindings,
        } = user_message;
        let Some((name, rest, rest_offset)) = parse_slash_name(&text) else {
            self.submit_user_message(UserMessage {
                text,
                local_images,
                remote_image_urls,
                text_elements,
                mention_bindings,
            });
            return QueueDrain::Stop;
        };

        if name.contains('/') {
            self.submit_user_message(UserMessage {
                text,
                local_images,
                remote_image_urls,
                text_elements,
                mention_bindings,
            });
            return QueueDrain::Stop;
        }

        let service_tier_commands = self.current_model_service_tier_commands();
        let Some(command) =
            find_slash_command(name, self.builtin_command_flags(), &service_tier_commands)
        else {
            self.add_info_message(
                format!(
                    r#"Unrecognized command '/{name}'. Type "/" for a list of supported commands."#
                ),
                /*hint*/ None,
            );
            return QueueDrain::Continue;
        };

        if rest.is_empty() {
            return match command {
                SlashCommandItem::Builtin(cmd) => {
                    self.dispatch_command_from_source(cmd, SlashCommandDispatchSource::Queued);
                    self.queued_command_drain_result(cmd)
                }
                SlashCommandItem::ServiceTier(command) => {
                    self.handle_service_tier_command_dispatch(command);
                    QueueDrain::Continue
                }
            };
        }

        if !command.supports_inline_args() {
            self.submit_user_message(UserMessage {
                text,
                local_images,
                remote_image_urls,
                text_elements,
                mention_bindings,
            });
            return QueueDrain::Stop;
        }
        let SlashCommandItem::Builtin(cmd) = command else {
            self.submit_user_message(UserMessage {
                text,
                local_images,
                remote_image_urls,
                text_elements,
                mention_bindings,
            });
            return QueueDrain::Stop;
        };

        let trimmed_start = rest.trim_start();
        let leading_trimmed = rest.len().saturating_sub(trimmed_start.len());
        let trimmed_rest = trimmed_start.trim_end();
        let args_elements =
            slash_args_elements(trimmed_rest, rest_offset + leading_trimmed, &text_elements);
        self.dispatch_prepared_command_with_args(
            cmd,
            PreparedSlashCommandArgs {
                args: trimmed_rest.to_string(),
                text_elements: args_elements,
                pending_pastes,
                local_images,
                remote_image_urls,
                mention_bindings,
                source: SlashCommandDispatchSource::Queued,
            },
        );
        self.queued_command_drain_result(cmd)
    }

    pub(super) fn builtin_command_flags(&self) -> BuiltinCommandFlags {
        #[cfg(target_os = "windows")]
        let allow_elevate_sandbox = {
            let windows_sandbox_level = self.windows_sandbox_config.level();
            matches!(windows_sandbox_level, WindowsSandboxLevel::RestrictedToken)
                && self.windows_sandbox_local_server
                && self.windows_sandbox_host == crate::app::WindowsSandboxHost::Local
                && self
                    .windows_sandbox_config
                    .allows(WindowsSandboxSetupMode::Elevated)
        };
        #[cfg(not(target_os = "windows"))]
        let allow_elevate_sandbox = false;

        BuiltinCommandFlags {
            collaboration_modes_enabled: self.collaboration_modes_enabled(),
            connectors_enabled: self.connectors_enabled(),
            plugins_command_enabled: self.config.features.enabled(Feature::Plugins),
            token_activity_command_enabled: self.has_codex_backend_auth(),
            goal_command_enabled: self.config.features.enabled(Feature::Goals),
            service_tier_commands_enabled: !self.current_model_service_tier_commands().is_empty(),
            daybreak_command_description: self.daybreak_command_description(),
            voice_command_enabled: self.realtime_conversation_available_for_thread,
            allow_elevate_sandbox,
            side_conversation_active: self.active_side_conversation,
        }
    }

    pub(crate) fn dispatch_usage(&mut self, args: String) {
        if self.refuse_pending_account_operation() {
            return;
        }
        self.picker_usage_mut()
            .record_command(SlashCommand::Usage.command());
        self.show_usage(args.trim());
    }

    fn show_usage(&mut self, args: &str) {
        if !self.has_codex_backend_auth() {
            self.add_error_message(USAGE_CHATGPT_LOGIN_REQUIRED.to_string());
        } else if args.is_empty() {
            self.open_usage_menu();
        } else if let Some(view) = crate::analytics::TokenActivityView::parse(args) {
            self.app_event_tx
                .send(AppEvent::OpenAnalytics { view: Some(view) });
        } else {
            self.add_error_message("Usage: /usage [daily|weekly|cumulative]".to_string());
        }
    }

    fn queued_command_drain_result(&self, cmd: SlashCommand) -> QueueDrain {
        if self.is_user_turn_pending_or_running()
            || (!self.bottom_pane.no_modal_or_popup_active()
                && self.bottom_pane.active_view_id() != Some(crate::bottom_pane::STATUS_VIEW_ID))
        {
            return QueueDrain::Stop;
        }
        match cmd {
            SlashCommand::Status
            | SlashCommand::Context
            | SlashCommand::Comms
            | SlashCommand::ContextRole
            | SlashCommand::Reload
            | SlashCommand::Jira
            | SlashCommand::Pwd
            | SlashCommand::Usage
            | SlashCommand::AutoReset
            | SlashCommand::Reserve
            | SlashCommand::DebugConfig
            | SlashCommand::Ps
            | SlashCommand::Stop
            | SlashCommand::Mcp
            | SlashCommand::Apps
            | SlashCommand::Plugins
            | SlashCommand::Rollout
            | SlashCommand::Copy
            | SlashCommand::Raw
            | SlashCommand::Vim
            | SlashCommand::Daybreak
            | SlashCommand::Diff
            | SlashCommand::App
            | SlashCommand::Rename
            | SlashCommand::Voice
            | SlashCommand::Recap
            | SlashCommand::Slow
            | SlashCommand::TestApproval => QueueDrain::Continue,
            SlashCommand::Cd => match self.thread_id {
                Some(thread_id) if self.can_change_working_directory(thread_id) => QueueDrain::Stop,
                _ => QueueDrain::Continue,
            },
            SlashCommand::Warnings
            | SlashCommand::Export
            | SlashCommand::New
            | SlashCommand::Archive
            | SlashCommand::Delete
            | SlashCommand::Clear
            | SlashCommand::Resume
            | SlashCommand::Fork
            | SlashCommand::Farm
            | SlashCommand::FarmFresh
            | SlashCommand::Compact
            | SlashCommand::Review
            | SlashCommand::Model
            | SlashCommand::Effort
            | SlashCommand::Account
            | SlashCommand::Presets
            | SlashCommand::Plan
            | SlashCommand::Pins
            | SlashCommand::PlanReview
            | SlashCommand::Alarms
            | SlashCommand::Goal
            | SlashCommand::Btw
            | SlashCommand::Keymap
            | SlashCommand::Agents
            | SlashCommand::MultiAgents
            | SlashCommand::Permissions
            | SlashCommand::Yolo
            | SlashCommand::ElevateSandbox
            | SlashCommand::Experimental
            | SlashCommand::AutoReview
            | SlashCommand::Memories
            | SlashCommand::Quit
            | SlashCommand::Logout
            | SlashCommand::Skills
            | SlashCommand::Hooks
            | SlashCommand::Title
            | SlashCommand::Statusline
            | SlashCommand::Config
            | SlashCommand::Theme
            | SlashCommand::Shimmer => QueueDrain::Stop,
        }
    }

    fn ensure_slash_command_allowed_in_side_conversation(&mut self, cmd: SlashCommand) -> bool {
        if !self.active_side_conversation || cmd.available_in_side_conversation() {
            return true;
        }
        self.add_error_message(format!(
            "'/{}' is unavailable in side conversations. {SIDE_SLASH_COMMAND_UNAVAILABLE_HINT}",
            cmd.command()
        ));
        if !cmd.requires_dispatch_validation() {
            self.bottom_pane.drain_pending_submission_state();
        }
        false
    }

    fn ensure_side_command_allowed_outside_review(&mut self, cmd: SlashCommand) -> bool {
        if cmd != SlashCommand::Btw || !self.review.is_review_mode {
            return true;
        }

        let command = cmd.command();
        self.add_error_message(format!(
            "'/{command}' is unavailable while code review is running."
        ));
        self.bottom_pane.drain_pending_submission_state();
        false
    }
}
