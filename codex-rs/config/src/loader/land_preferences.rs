//! Controller and worker are different readers of the operator's configuration.
//! Never build a worker layer by subtracting known secrets from the user file.

use crate::ConfigLayerEntry;
use crate::ConfigLayerSource;
use crate::config_toml::FarmExecutorConfig;
use crate::config_toml::ModelProviderContextDefaults;
use codex_features::FeatureToml;
use codex_file_system::ExecutorFileSystem;
use codex_file_system::ReadFileOptions;
use codex_protocol::config_types::AutoCompactTokenLimitScope;
use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::Verbosity;
use codex_protocol::openai_models::ReasoningEffort;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;
use std::collections::BTreeMap;
use std::io;
use toml::Value;

// Host has its own CODEX_HOME. The ordinary profile is still a user
// profile, not a project's executable configuration.
pub(super) fn is_operator_home(directory: &std::path::Path) -> bool {
    codex_http_client::disclosure::controlled()
        && std::env::home_dir().as_deref() == Some(directory)
}

/// Only presentation settings enter the controller's config stack. In particular,
/// the host's default model, provider and launch settings must not override a land.
pub(super) async fn controller(
    fs: &dyn ExecutorFileSystem,
    file: &AbsolutePathBuf,
) -> io::Result<ConfigLayerEntry> {
    let contents = fs
        .read_file_text(
            &PathUri::from_abs_path(file),
            ReadFileOptions::default(),
            /*sandbox*/ None,
        )
        .await?;
    let mut table: toml::Table =
        toml::from_str(&contents).map_err(|_| io::Error::other("invalid operator config.toml"))?;
    table.retain(|key, _| {
        matches!(
            key,
            "tui"
                | "audio"
                | "notice"
                | "disable_paste_burst"
                | "hide_agent_reasoning"
                | "show_raw_agent_reasoning"
        )
    });
    if let Some(Value::Table(tui)) = table.get_mut("tui") {
        // The installed roster, not an SSH preference, selects a land.
        tui.remove("ssh_backends");
        tui.remove("default_hosts");
        tui.remove("status_line_provider");
    }
    table.insert(
        "history".into(),
        Value::Table(toml::toml! { persistence = "none" }),
    );
    table.insert("check_for_update_on_startup".into(), Value::Boolean(false));
    Ok(ConfigLayerEntry::new(
        ConfigLayerSource::User {
            file: file.clone(),
            profile: None,
        },
        Value::Table(table),
    ))
}

/// Closed, data-only subset of the operator profile. The inference selection
/// (model, provider, effort, tier and payer) belongs to the destination.
#[derive(Deserialize, Serialize)]
struct Defaults {
    model_context_window: Option<i64>,
    model_auto_compact_token_limit: Option<i64>,
    model_auto_compact_token_limit_scope: Option<AutoCompactTokenLimitScope>,
    model_post_turn_compact_threshold_percent: Option<u8>,
    model_provider_context_defaults: Option<BTreeMap<String, ModelProviderContextDefaults>>,
    plan_mode_reasoning_effort: Option<ReasoningEffort>,
    model_reasoning_summary: Option<ReasoningSummary>,
    model_verbosity: Option<Verbosity>,
    personality: Option<Personality>,
    project_doc_max_bytes: Option<usize>,
    tool_output_token_limit: Option<usize>,
    include_environment_context: Option<bool>,
    include_environment_context_time: Option<bool>,
    agents: Option<Agents>,
    features: Option<Features>,
    wrangler: Option<Delegation>,
}

#[derive(Deserialize, Serialize)]
struct Features {
    multi_agent_v2: Option<FeatureToml<AgentLimits>>,
}

// The full feature table also holds prompt overrides and remote service settings.
#[derive(Default, Deserialize, PartialEq, Eq, Serialize)]
struct AgentLimits {
    enabled: Option<bool>,
    max_concurrent_threads_per_session: Option<usize>,
    min_wait_timeout_ms: Option<i64>,
    max_wait_timeout_ms: Option<i64>,
    default_wait_timeout_ms: Option<i64>,
    wait_agent_batch_window_ms: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct Agents {
    #[serde(alias = "max_threads")]
    max_concurrent_threads_per_session: Option<usize>,
    max_depth: Option<i32>,
    default_subagent_model: Option<String>,
    default_subagent_reasoning_effort: Option<ReasoningEffort>,
    interrupt_message: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct Delegation {
    farm: Option<Farm>,
}

#[derive(Deserialize, Serialize)]
struct Farm {
    model: Option<String>,
    reasoning_effort: Option<ReasoningEffort>,
    providers: Option<BTreeMap<String, FarmExecutorConfig>>,
}

/// Only this serialization may enter the common, read-only system layer.
pub fn worker_defaults(contents: &str) -> io::Result<String> {
    let mut defaults: Defaults = toml::from_str(contents)
        .map_err(|_| io::Error::other("invalid worker defaults in operator config.toml"))?;
    defaults.features = defaults
        .features
        .filter(|features| match &features.multi_agent_v2 {
            Some(FeatureToml::Enabled(_)) => true,
            Some(FeatureToml::Config(limits)) => *limits != AgentLimits::default(),
            None => false,
        });
    toml::to_string(&defaults).map_err(io::Error::other)
}

/// A controller can express a preference, never issue a credential. The grant
/// publisher can match it only to an account it already knows independently.
#[derive(Clone, Copy)]
pub enum Subscription {
    Chatgpt,
    Claude,
}

impl Subscription {
    pub fn file(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt.choice",
            Self::Claude => "claude.choice",
        }
    }

    pub fn choice(self, id: &str) -> String {
        let hash = Sha256::new()
            .chain_update(self.file())
            .chain_update([0])
            .chain_update(id);
        format!("{:x}", hash.finalize())
    }

    /// No preference inherits the operator's choice. An unavailable preference
    /// must not silently reassign new work to another payer.
    pub fn selected<'a>(
        self,
        home: &std::path::Path,
        fallback: Option<String>,
        accounts: impl Iterator<Item = &'a String>,
    ) -> io::Result<Option<String>> {
        let mut accounts = accounts;
        match std::fs::read_to_string(home.join("preferences").join(self.file())) {
            Ok(choice) => Ok(accounts.find(|id| self.choice(id) == choice).cloned()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(id) = fallback {
                    return Ok(accounts.any(|candidate| candidate == &id).then_some(id));
                }
                let first = accounts.next();
                Ok(first.filter(|_| accounts.next().is_none()).cloned())
            }
            Err(err) => Err(err),
        }
    }
}

/// The publisher projects a selected Claude account alongside its grant.
/// A stale worker config must not override it, even when the grant disappears.
pub fn with_grants(
    mut prefs: crate::config_toml::WranglerConfig,
) -> io::Result<crate::config_toml::WranglerConfig> {
    if let Some(directory) = codex_http_client::disclosure::grant_directory() {
        prefs.default_claude_account =
            match std::fs::read_to_string(directory.join("claude/default")) {
                Ok(id) => Some(id),
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) => return Err(err),
            };
    }
    Ok(prefs)
}
