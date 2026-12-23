//! First-thread overrides come from invocation inputs and deliberate product choices.
//! Explicit profile launches retain their existing resolved-config path until server profile
//! selection is available for connected launches.

use crate::legacy_core::config::Config;
use crate::legacy_core::config::ConfigOverrides;
use codex_app_server_protocol::ApprovalsReviewer;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::ThreadStartParams;
use codex_app_server_protocol::ThreadStartResponse;
use codex_config::LoaderOverrides;
use codex_protocol::protocol::AskForApproval as CoreAskForApproval;
use std::collections::HashMap;

pub(super) fn ensure_draft_start(
    response: &ThreadStartResponse,
    config: &Config,
    expected: &codex_app_server_protocol::DraftBinding,
) -> super::Result<()> {
    let tier = |value: &Option<String>| {
        value
            .as_deref()
            .filter(|id| *id != "default")
            .map(str::to_owned)
    };
    color_eyre::eyre::ensure!(
        response.draft.as_ref() == Some(expected)
            && response.model_provider == config.model_provider_id
            && Some(response.model.as_str()) == config.model.as_deref()
            && response.openrouter_transport == config.openrouter_transport
            && config
                .model_reasoning_effort
                .as_ref()
                .is_none_or(|effort| response.reasoning_effort.as_ref() == Some(effort))
            && tier(&response.service_tier) == tier(&config.service_tier),
        "The server did not confirm the selected model, settings and login. Check /model and /account."
    );
    Ok(())
}

pub(super) async fn release_unconfirmed(handle: &super::AppServerRequestHandle, thread_id: &str) {
    use codex_app_server_protocol as api;
    if let Err(error) = super::session_preparation::request::<api::ThreadUnsubscribeResponse>(
        super::session_preparation::RequestPolicy::Interactive,
        handle,
        api::ClientRequest::ThreadUnsubscribe {
            request_id: api::RequestId::String(uuid::Uuid::new_v4().to_string()),
            params: api::ThreadUnsubscribeParams {
                thread_id: thread_id.to_owned(),
            },
        },
    )
    .await
    {
        tracing::warn!(%error, "Could not detach unconfirmed new chat");
    }
}

#[derive(Clone, Default)]
pub(crate) struct StartupLaunchChoices {
    pub(crate) model: Option<String>,
    pub(crate) draft: Option<crate::chatwidget::DraftContext>,
    pub(crate) effort: Option<serde_json::Value>,
    provider: Option<String>,
    selected_profile: bool,
    inherit_sandbox: bool,
    pub(super) approval_policy: StartupApprovalPolicy,
    pub(super) approvals_reviewer: StartupApprovalsReviewer,
}

#[derive(Clone, Default)]
pub(super) enum StartupApprovalPolicy {
    #[default]
    ResolvedConfig,
    Invocation(Option<AskForApproval>),
    ConfigOverride(HashMap<String, serde_json::Value>),
    Projectless(AskForApproval),
}

#[derive(Clone, Copy, Default)]
pub(super) enum StartupApprovalsReviewer {
    #[default]
    Config,
    Invocation(Option<ApprovalsReviewer>),
}

impl StartupLaunchChoices {
    pub(crate) fn set_initial_permission_preset(&mut self, preset: &Config) {
        self.inherit_sandbox = false;
        self.approval_policy = StartupApprovalPolicy::ResolvedConfig;
        // Keep the request so the server can warn on managed fallback and restore the
        // requested reviewer if the restriction lifts.
        let requested = preset
            .requested_approvals_reviewer
            .unwrap_or(preset.approvals_reviewer);
        self.approvals_reviewer = StartupApprovalsReviewer::Invocation(Some(requested.into()));
    }

    pub(crate) fn from_launch(
        cli_overrides: &[(String, toml::Value)],
        harness_overrides: &ConfigOverrides,
        loader_overrides: &LoaderOverrides,
    ) -> Self {
        if loader_overrides.user_config_profile.is_some() {
            return Self {
                provider: harness_overrides.model_provider.clone(),
                selected_profile: true,
                ..Self::default()
            };
        }
        let value = |key| {
            cli_overrides
                .iter()
                .rev()
                .find(|(path, _)| path == key)
                .map(|(_, value)| value)
        };
        let approval_policy = if let Some(policy) = harness_overrides.approval_policy {
            StartupApprovalPolicy::Invocation(Some(policy.into()))
        } else if let Some(value) =
            codex_config::build_cli_overrides_layer(cli_overrides).get("approval_policy")
        {
            if value.is_str()
                && let Ok(policy) = value.clone().try_into::<CoreAskForApproval>()
            {
                StartupApprovalPolicy::Invocation(Some(policy.into()))
            } else {
                // Preserve each original assignment boundary: parent assignments replace,
                // while dotted assignments merge with the server's CLI layer.
                let overrides = cli_overrides
                    .iter()
                    .filter_map(|(path, _)| {
                        let mut keys = path.split('.');
                        if keys.next()? != "approval_policy"
                            || cli_overrides.iter().any(|(parent, _)| {
                                path.strip_prefix(parent)
                                    .is_some_and(|suffix| suffix.starts_with('.'))
                            })
                        {
                            return None;
                        }
                        let value = keys.try_fold(value, |value, key| value.get(key))?;
                        Some((path.clone(), serde_json::json!(value)))
                    })
                    .collect();
                StartupApprovalPolicy::ConfigOverride(overrides)
            }
        } else {
            StartupApprovalPolicy::Invocation(None)
        };
        Self {
            draft: None,
            model: harness_overrides.model.clone().or_else(|| {
                value("model")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            }),
            effort: value("model_reasoning_effort")
                .and_then(|value| serde_json::to_value(value).ok()),
            provider: harness_overrides.model_provider.clone().or_else(|| {
                value("model_provider")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            }),
            selected_profile: false,
            inherit_sandbox: harness_overrides.sandbox_mode.is_none()
                && harness_overrides.permission_profile.is_none()
                && harness_overrides.default_permissions.is_none()
                && !cli_overrides.iter().any(|(key, _)| {
                    matches!(
                        key.split('.').next(),
                        Some(
                            "default_permissions"
                                | "sandbox_mode"
                                | "sandbox_workspace_write"
                                | "permissions"
                                | "network"
                        )
                    )
                }),
            approval_policy,
            approvals_reviewer: StartupApprovalsReviewer::Invocation(
                harness_overrides
                    .approvals_reviewer
                    .or_else(|| value("approvals_reviewer")?.clone().try_into().ok())
                    .map(Into::into),
            ),
        }
    }

    pub(crate) fn apply_projectless_approval_policy(
        &mut self,
        policy: Option<CoreAskForApproval>,
        allowed: Option<&[AskForApproval]>,
    ) {
        if let StartupApprovalPolicy::Invocation(None) = self.approval_policy
            && let Some(policy) = policy.map(AskForApproval::from)
            && allowed.is_none_or(|allowed| allowed.contains(&policy))
        {
            self.approval_policy = StartupApprovalPolicy::Projectless(policy);
        }
    }

    pub(super) fn configure(
        self,
        params: &mut ThreadStartParams,
        mode: super::ThreadParamsMode,
        config: &Config,
    ) {
        params.ambient_permissions = self.inherit_sandbox
            && matches!(
                self.approval_policy,
                StartupApprovalPolicy::Invocation(None) | StartupApprovalPolicy::Projectless(_)
            )
            && matches!(
                self.approvals_reviewer,
                StartupApprovalsReviewer::Invocation(None)
            );
        // Local drafts already resolved projectless defaults. A remote draft must
        // inherit the server's sandbox, not the laptop's.
        let local_draft = self.draft.is_some() && mode == super::ThreadParamsMode::Embedded;
        if local_draft
            && matches!(
                self.approval_policy,
                StartupApprovalPolicy::Invocation(None)
            )
        {
            params.approval_policy = Some(config.permissions.approval_policy.value().into());
        }
        if self.inherit_sandbox
            && !local_draft
            && !matches!(self.approval_policy, StartupApprovalPolicy::Projectless(_))
        {
            params.sandbox = None;
            params.permissions = None;
            super::remove_permission_config_overrides(&mut params.config);
        }
        if self.selected_profile {
            params.model_provider = self.provider.or(params.model_provider.take());
            return;
        }
        if let StartupApprovalPolicy::ConfigOverride(overrides) = self.approval_policy {
            params.config.get_or_insert_default().extend(overrides);
        }
        params.model = self.model;
        params.model_provider = self.provider;
        if let Some(overrides) = params.config.as_mut() {
            overrides.remove("model_reasoning_effort");
        }
        if let Some(effort) = self.effort {
            params
                .config
                .get_or_insert_default()
                .insert("model_reasoning_effort".into(), effort);
        }
    }
}
