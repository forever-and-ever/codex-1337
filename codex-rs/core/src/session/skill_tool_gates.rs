//! A grant belongs to a thread; an enabled, trusted registration belongs to its skill catalogue.
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::config::Config;
use crate::environment_selection::TurnEnvironmentSnapshot;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::skills::HostSkillDiscovery;
use codex_extension_api::ExtensionData;
use codex_features::Feature;
use codex_file_system::EnvironmentAccess;
use codex_protocol::protocol::SessionSource;
use codex_skills_extension::HostSkillsSnapshot;
use codex_utils_plugins::PluginSkillRoot;

struct GateRegistrations {
    snapshot: Arc<HostSkillsSnapshot>,
    configured: BTreeSet<String>,
    skills: BTreeSet<String>,
}

impl GateRegistrations {
    fn new(
        config: &Config,
        snapshot: Arc<HostSkillsSnapshot>,
        configured: BTreeSet<String>,
    ) -> Self {
        let mut skills = configured.clone();
        codex_skills_extension::retain_trusted_tool_gate_skills(
            snapshot.outcome(),
            &config.codex_home,
            &mut skills,
        );
        for name in configured.difference(&skills) {
            tracing::warn!(skill = %name, "tool gate has no enabled, unambiguous, explicit-only host skill registration");
        }
        Self {
            snapshot,
            configured,
            skills,
        }
    }

    fn intersect(&self, mut active: BTreeSet<String>) -> BTreeSet<String> {
        active.retain(|name| self.skills.contains(name));
        active
    }
}

async fn grants(session: &Session) -> BTreeSet<String> {
    session.tool_gate_skills().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "could not read thread skill grants; gated tools unavailable");
        BTreeSet::new()
    })
}

pub(crate) async fn eligible_skills(session: &Session, turn: &TurnContext) -> BTreeSet<String> {
    if turn.config.tool_gates.is_empty() {
        return BTreeSet::new();
    }
    let snapshot = turn.extension_data.get::<HostSkillDiscovery>().map_or_else(
        || turn.skills_snapshot(),
        |discovery| Arc::clone(&discovery.snapshot),
    );
    let registrations = turn_registrations(turn, &turn.config, snapshot);
    if registrations.skills.is_empty() {
        return BTreeSet::new();
    }
    registrations.intersect(grants(session).await)
}

fn turn_registrations(
    turn: &TurnContext,
    config: &Config,
    snapshot: Arc<HostSkillsSnapshot>,
) -> Arc<GateRegistrations> {
    let configured = config.tool_gates.skill_names().map(str::to_owned).collect();
    let cached = turn.extension_data.get::<GateRegistrations>();
    match cached {
        Some(cached)
            if Arc::ptr_eq(&cached.snapshot, &snapshot) && cached.configured == configured =>
        {
            cached
        }
        _ => {
            let registered = Arc::new(GateRegistrations::new(config, snapshot, configured));
            turn.extension_data.insert_arc(Arc::clone(&registered));
            registered
        }
    }
}

pub(crate) async fn eligible_skills_for_step(
    session: &Session,
    turn: &TurnContext,
    step_store: &ExtensionData,
    config: &Config,
) -> BTreeSet<String> {
    let snapshot = HostSkillsSnapshot::for_step(step_store, &turn.extension_data)
        .unwrap_or_else(|| turn.skills_snapshot());
    let registrations = turn_registrations(turn, config, snapshot);
    if registrations.skills.is_empty() {
        return BTreeSet::new();
    }
    let active = registrations.intersect(grants(session).await);
    if active.is_empty() || same_skill_settings(&turn.config, config) {
        return active;
    }

    // Do not let a turn's retained discovery undo a newly accepted skill disable or shadow.
    latest_registrations(session, config)
        .await
        .map_or_else(BTreeSet::new, |latest| latest.intersect(active))
}

pub(crate) fn same_skill_settings(issued: &Config, current: &Config) -> bool {
    fn skills_layers(
        config: &Config,
    ) -> impl Iterator<
        Item = (
            &codex_config::ConfigLayerSource,
            bool,
            &codex_config::TomlValue,
        ),
    > {
        config
            .config_layer_stack
            .all_layers_low_to_high()
            .filter_map(|layer| {
                Some((
                    &layer.name,
                    layer.is_disabled(),
                    layer.config.get("skills")?,
                ))
            })
    }

    issued.codex_home == current.codex_home
        && issued.plugins == current.plugins
        && issued.config_layer_stack.requirements().plugins
            == current.config_layer_stack.requirements().plugins
        && [
            Feature::Plugins,
            Feature::RemotePlugin,
            Feature::SkipHostSkillDiscovery,
        ]
        .into_iter()
        .all(|feature| issued.features.enabled(feature) == current.features.enabled(feature))
        && skills_layers(issued).eq(skills_layers(current))
}

/// Thread-scoped MCP calls made without a model step must use the same host discovery
/// rules, not invent an execution step or trust the caller's copy of the catalogue.
pub(crate) async fn eligible_skills_for_config(
    session: &Session,
    config: &Config,
) -> BTreeSet<String> {
    if config.tool_gates.is_empty() {
        return BTreeSet::new();
    }
    let active = grants(session).await;
    if active.is_empty() {
        return active;
    }
    latest_registrations(session, config)
        .await
        .map_or_else(BTreeSet::new, |latest| latest.intersect(active))
}

async fn latest_registrations(session: &Session, config: &Config) -> Option<GateRegistrations> {
    let snapshot = discover_tool_gate_skills_for_config(session, config).await?;
    let configured = config.tool_gates.skill_names().map(str::to_owned).collect();
    Some(GateRegistrations::new(config, snapshot, configured))
}

pub(crate) async fn discover_tool_gate_skills_for_config(
    session: &Session,
    config: &Config,
) -> Option<Arc<HostSkillsSnapshot>> {
    let (source, disabled) = {
        let state = session.state.lock().await;
        let config = &state.session_configuration;
        (
            config.session_source.clone(),
            config.disabled_plugin_ids.clone(),
        )
    };
    let plugins = session
        .services
        .plugins_manager
        .plugins_for_config(&config.plugins_config_input())
        .await
        .without_plugins(&disabled);
    let environments = session.services.turn_environments.snapshot_now();
    let discovery = session
        .discover_host_skills(
            config,
            &source,
            plugins.effective_plugin_skill_roots(),
            &environments,
        )
        .await?;
    Some(discovery.snapshot)
}

impl Session {
    #[expect(
        clippy::expect_used,
        reason = "poisoned permission grants must not authorize skill discovery"
    )]
    pub(super) fn discover_host_skills<'a>(
        &'a self,
        per_turn_config: &'a Config,
        source: &'a SessionSource,
        effective_skill_roots: Vec<PluginSkillRoot>,
        turn_environments: &'a TurnEnvironmentSnapshot,
    ) -> futures::future::BoxFuture<'a, Option<HostSkillDiscovery>> {
        Box::pin(async move {
            if crate::tool_policy::untrusted_input(source, self.tool_policy_ceiling)
                || (per_turn_config
                    .features
                    .enabled(Feature::SkipHostSkillDiscovery)
                    && !self.services.extensions.requires_host_skill_discovery())
            {
                return None;
            }
            let (skills_input, fs) = crate::skills::skills_load_input_for_environments(
                per_turn_config,
                &self.services.plugins_manager,
                effective_skill_roots,
                turn_environments,
            );
            let access = fs.map(|environment| {
                let grants = self
                    .services
                    .granted_permissions_by_environment_id
                    .lock()
                    .expect("session permission grants lock poisoned")
                    .get(&environment.selection.environment_id)
                    .cloned();
                environment.fs_accessor(grants)
            });
            let snapshot = self
                .services
                .skills_service
                .snapshot_for_config_on_executor(
                    &skills_input,
                    fs.zip(access.as_ref()).map(|(environment, access)| {
                        (
                            environment.environment().filesystem_ref(),
                            access as &dyn EnvironmentAccess,
                        )
                    }),
                )
                .await;
            let repository = fs
                .zip(access.as_ref())
                .map(|(environment, access)| (environment.cwd().clone(), access.cache_key()));
            Some(HostSkillDiscovery {
                input: Arc::new(skills_input),
                repository,
                snapshot: Arc::new(snapshot),
            })
        })
    }
}
