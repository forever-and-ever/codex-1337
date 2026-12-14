//! Tool policy and reviewer choice resolve names against the same scopes.
//! Managed approvals have no title fallback.

use super::AppToolPolicyEvaluator;
use super::decision;
use codex_config::types::AppConfig;
use codex_config::types::AppLinkConfig;
use codex_config::types::AppToolConfig;
use codex_config::types::ApprovalsReviewer;
use codex_config::types::AppsConfigToml;
use codex_config::types::AppsDefaultConfig;

pub(super) struct Binding<'a> {
    pub(super) tool: Option<&'a AppToolConfig>,
    pub(super) link: Option<&'a AppLinkConfig>,
    pub(super) app: Option<&'a AppConfig>,
    pub(super) defaults: Option<&'a AppsDefaultConfig>,
}

impl<'a> Binding<'a> {
    pub(super) fn resolve(
        config: Option<&'a AppsConfigToml>,
        connector_id: Option<&str>,
        link_id: Option<&str>,
        tool: Option<(&str, Option<&str>)>,
    ) -> Self {
        let app = connector_id.and_then(|id| config?.apps.get(id));
        Self {
            tool: tool.and_then(|(name, title)| app?.tools.as_ref()?.for_tool(name, title)),
            link: link_id.and_then(|id| app?.links.as_ref()?.links.get(id)),
            app,
            defaults: config.and_then(|cfg| cfg.default.as_ref()),
        }
    }

    pub(super) fn enabled(&self) -> bool {
        decision::setting(
            self.app.map(|app| app.enabled),
            self.defaults.map(|d| d.enabled),
        )
    }
}

impl AppToolPolicyEvaluator<'_> {
    /// Resolve the requested reviewer. The issuing turn still enforces managed requirements.
    pub fn reviewer(
        &self,
        connector_id: Option<&str>,
        link_id: Option<&str>,
        tool: Option<(&str, Option<&str>)>,
    ) -> Option<ApprovalsReviewer> {
        let binding = Binding::resolve(self.apps_config.as_ref(), connector_id, link_id, tool);
        binding
            .tool
            .and_then(|tool| tool.approvals_reviewer)
            .or_else(|| binding.link.and_then(|link| link.approvals_reviewer))
            .or_else(|| binding.app.and_then(|app| app.approvals_reviewer))
            .or_else(|| {
                binding
                    .defaults
                    .and_then(|defaults| defaults.approvals_reviewer)
            })
    }
}
