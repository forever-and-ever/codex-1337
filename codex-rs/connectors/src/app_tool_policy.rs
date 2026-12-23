use codex_config::AppsRequirementsToml;
use codex_config::ConfigLayerMetadata;
use codex_config::ConfigLayerStack;
use codex_config::TomlValue;
use codex_config::merge_toml_values;
use codex_config::types::AppToolApproval;
use codex_config::types::ApprovalsReviewer;
use codex_config::types::AppsConfigToml;
use codex_config::types::PluginsConfigToml;
use serde::Deserialize;
use std::collections::HashMap;

use crate::AppInfo;

/// The caller must also verify that the tool belongs to the host-owned Apps server.
pub fn connector_supports_encrypted_arguments(
    plugins: &PluginsConfigToml,
    connector_id: Option<&str>,
) -> bool {
    let connectors: &[(&str, &str)] = &[];
    connectors.iter().any(|(id, plugin)| {
        Some(*id) == connector_id
            && plugins.plugins.get(*plugin).and_then(|p| p.enabled) == Some(true)
            && plugins.allows_plugin(plugin)
    })
}

/// The effective enablement and approval policy for one app tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppToolPolicy {
    pub enabled: bool,
    pub approval: AppToolApproval,
}

impl Default for AppToolPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            approval: AppToolApproval::Auto,
        }
    }
}

/// App and account metadata used to evaluate one tool.
#[derive(Debug, Clone, Copy)]
pub struct AppToolPolicyInput<'a> {
    pub connector_id: Option<&'a str>,
    pub link_id: Option<&'a str>,
    pub tool_name: &'a str,
    pub tool_title: Option<&'a str>,
    pub destructive_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
}

/// Resolves app tool policy against one immutable config snapshot.
///
/// Callers should construct one evaluator and reuse it for every tool in the
/// same exposure build so config layers are merged and decoded only once.
pub struct AppToolPolicyEvaluator<'a> {
    apps_config: Option<AppsConfigToml>,
    requirements_apps_config: Option<&'a AppsRequirementsToml>,
}

impl<'a> AppToolPolicyEvaluator<'a> {
    pub fn new(config_layer_stack: &'a ConfigLayerStack) -> Self {
        let apps_config = apps_config_from_layer_stack(config_layer_stack);
        let requirements_apps_config = config_layer_stack.requirements_toml().apps.as_ref();
        Self::from_parts(apps_config, requirements_apps_config)
    }

    pub fn policy(&self, input: AppToolPolicyInput<'_>) -> AppToolPolicy {
        let managed_approval = managed_app_tool_approval(
            self.requirements_apps_config,
            input.connector_id,
            input.tool_name,
        );
        app_tool_policy_from_apps_config(self.apps_config.as_ref(), input, managed_approval)
    }

    /// Explicit reviewer for this tool and account, before model or managed reviewer overrides.
    pub fn configured_reviewer(
        &self,
        connector_id: Option<&str>,
        link_id: Option<&str>,
        tool: Option<(&str, Option<&str>)>,
    ) -> Option<ApprovalsReviewer> {
        let apps = self.apps_config.as_ref()?;
        let app = connector_id.and_then(|id| apps.apps.get(id));
        tool.and_then(|(name, title)| app?.tools.as_ref()?.for_tool(name, title))
            .and_then(|tool| tool.approvals_reviewer)
            .or_else(|| {
                link_id
                    .and_then(|id| app?.links.as_ref()?.links.get(id))
                    .and_then(|link| link.approvals_reviewer)
            })
            .or_else(|| app.and_then(|app| app.approvals_reviewer))
            .or_else(|| apps.default.as_ref()?.approvals_reviewer)
    }

    /// Returns the effective local and managed enablement for one connector.
    pub fn app_enabled(&self, connector_id: &str) -> bool {
        self.apps_config
            .as_ref()
            .map(|apps_config| app_is_enabled(apps_config, Some(connector_id)))
            .unwrap_or(true)
    }

    /// Applies app policy without overriding source state for unconfigured apps.
    pub fn apply_app_enabled_state(&self, mut apps: Vec<AppInfo>) -> Vec<AppInfo> {
        let Some(apps_config) = self.apps_config.as_ref() else {
            return apps;
        };

        for app in &mut apps {
            if apps_config.default.is_some() || apps_config.apps.contains_key(app.id.as_str()) {
                app.is_enabled = self.app_enabled(app.id.as_str());
            }
        }

        apps
    }

    fn from_parts(
        apps_config: Option<AppsConfigToml>,
        requirements_apps_config: Option<&'a AppsRequirementsToml>,
    ) -> Self {
        Self {
            apps_config: effective_apps_config(apps_config, requirements_apps_config),
            requirements_apps_config,
        }
    }
}

/// Reads the merged, unmanaged Apps configuration from a config-layer stack.
///
/// App settings from plugins enabled by configuration apply connector-wide.
/// Tables use the standard config merge, with earlier plugin names taking
/// precedence and explicit top-level app fields applied last.
/// Apps defined only by plugins inherit `apps._default.enabled` when `enabled` is omitted.
pub fn apps_config_from_layer_stack(
    config_layer_stack: &ConfigLayerStack,
) -> Option<AppsConfigToml> {
    let effective = config_layer_stack.effective_config();
    let overlays = apps_config_overlays(&effective);
    if overlays.is_empty() {
        return None;
    }
    let mut apps = TomlValue::Table(Default::default());
    for (_, overlay) in overlays {
        // Merge before decoding so omitted fields do not acquire serde defaults.
        merge_toml_values(&mut apps, &overlay);
    }
    // Resolve inheritance before AppConfig defaults a present table to enabled.
    if let Some(top_level) = effective.get("apps")
        && top_level
            .get("_default")
            .and_then(|defaults| defaults.get("enabled"))
            .and_then(TomlValue::as_bool)
            == Some(false)
    {
        for (id, app) in apps.as_table_mut()? {
            if top_level.get(id).is_none()
                && let Some(fields) = app.as_table_mut()
            {
                fields.entry("enabled").or_insert(TomlValue::Boolean(false));
            }
        }
    }
    let mut apps = AppsConfigToml::deserialize(apps).ok()?;
    if config_layer_stack.app_tool_preapproval_disabled() {
        apps.remove_tool_preapprovals();
    }
    Some(apps)
}

/// Projects field origins onto the effective `apps.*` paths using Apps precedence.
pub fn apps_config_origins_from_layer_stack(
    config_layer_stack: &ConfigLayerStack,
) -> HashMap<String, ConfigLayerMetadata> {
    let source_origins = config_layer_stack.origins();
    let mut origins = HashMap::new();
    for (prefix, _) in apps_config_overlays(&config_layer_stack.effective_config()) {
        let prefix = format!("{prefix}.");
        for (path, origin) in &source_origins {
            if let Some(field) = path.strip_prefix(&prefix)
                && (prefix == "apps." || !field.starts_with("_default."))
            {
                origins.insert(format!("apps.{field}"), origin.clone());
            }
        }
    }
    origins
}

fn apps_config_overlays(config: &TomlValue) -> Vec<(String, TomlValue)> {
    let mut overlays = Vec::new();
    if let Some(plugins) = config.get("plugins")
        && let Ok(policy) = PluginsConfigToml::deserialize(plugins.clone())
        && let Some(plugins) = plugins.as_table()
    {
        let mut plugins: Vec<_> = plugins.iter().collect();
        plugins.sort_unstable_by_key(|(name, _)| *name);
        for (name, plugin) in plugins.into_iter().rev() {
            let Some(plugin_config) = policy.plugins.get(name) else {
                continue;
            };
            if !plugin_config.enabled.unwrap_or(true) || !policy.allows_plugin(name) {
                continue;
            }
            if let Some(plugin_apps) = plugin.get("apps").and_then(TomlValue::as_table) {
                let mut plugin_apps = plugin_apps.clone();
                // Nested tables address connector IDs, not global Apps defaults.
                plugin_apps.remove("_default");
                if !plugin_apps.is_empty() {
                    overlays.push((
                        format!("plugins.{name}.apps"),
                        TomlValue::Table(plugin_apps),
                    ));
                }
            }
        }
    }

    if let Some(top_level_apps) = config.get("apps") {
        overlays.push(("apps".to_string(), top_level_apps.clone()));
    }
    overlays
}

pub fn app_is_enabled(apps_config: &AppsConfigToml, connector_id: Option<&str>) -> bool {
    binding::Binding::resolve(Some(apps_config), connector_id, None, None).enabled()
}

fn effective_apps_config(
    apps_config: Option<AppsConfigToml>,
    requirements_apps_config: Option<&AppsRequirementsToml>,
) -> Option<AppsConfigToml> {
    let had_apps_config = apps_config.is_some();
    let mut apps_config = apps_config.unwrap_or_default();
    apply_requirements_apps_constraints(&mut apps_config, requirements_apps_config);
    if had_apps_config || apps_config.default.is_some() || !apps_config.apps.is_empty() {
        Some(apps_config)
    } else {
        None
    }
}

fn apply_requirements_apps_constraints(
    apps_config: &mut AppsConfigToml,
    requirements_apps_config: Option<&AppsRequirementsToml>,
) {
    let Some(requirements_apps_config) = requirements_apps_config else {
        return;
    };

    for (app_id, requirement) in &requirements_apps_config.apps {
        if requirement.enabled == Some(false) {
            let app = apps_config.apps.entry(app_id.clone()).or_default();
            app.enabled = false;
        }
    }
}

fn managed_app_tool_approval(
    requirements_apps_config: Option<&AppsRequirementsToml>,
    connector_id: Option<&str>,
    tool_name: &str,
) -> Option<AppToolApproval> {
    let connector_id = connector_id?;
    requirements_apps_config?
        .apps
        .get(connector_id)?
        .tools
        .as_ref()?
        .tools
        .get(tool_name)?
        .approval_mode
}

mod binding;
mod decision;

fn app_tool_policy_from_apps_config(
    apps_config: Option<&AppsConfigToml>,
    input: AppToolPolicyInput<'_>,
    managed_approval: Option<AppToolApproval>,
) -> AppToolPolicy {
    let binding = binding::Binding::resolve(
        apps_config,
        input.connector_id,
        input.link_id,
        Some((input.tool_name, input.tool_title)),
    );
    let approval = decision::approval(
        managed_approval,
        binding.tool.and_then(|tool| tool.approval_mode),
        binding
            .link
            .and_then(|link| link.default_tools_approval_mode),
        binding.app.and_then(|app| app.default_tools_approval_mode),
        input.connector_id.is_some(),
        binding.defaults.and_then(|d| d.default_tools_approval_mode),
        AppToolApproval::Auto,
    );
    let enabled = decision::enabled(
        binding.enabled(),
        binding.tool.and_then(|tool| tool.enabled),
        binding.app.and_then(|app| app.default_tools_enabled),
        decision::Risk {
            hint: input.destructive_hint,
            enabled: decision::setting(
                binding.app.and_then(|app| app.destructive_enabled),
                binding.defaults.map(|d| d.destructive_enabled),
            ),
        },
        decision::Risk {
            hint: input.open_world_hint,
            enabled: decision::setting(
                binding.app.and_then(|app| app.open_world_enabled),
                binding.defaults.map(|d| d.open_world_enabled),
            ),
        },
    );
    AppToolPolicy { enabled, approval }
}

#[cfg(test)]
#[path = "app_tool_policy_tests.rs"]
mod tests;
