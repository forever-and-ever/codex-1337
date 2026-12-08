//! Move-only configuration work carried by navigation receipts.

use super::App;
use super::Config;
use super::ConfigBuilder;
use super::Path;
use super::PathBuf;
use super::Result;
use super::config_persistence;
use crate::local_settings::LocalSettings;
use crate::resume_permissions::DeferredResumePreset;

pub(super) struct ConfigRebuild {
    builder: ConfigBuilder,
    network: codex_http_client::NetworkPolicy,
    cwd: PathBuf,
    settings: LocalSettings,
    fallback: Option<Box<Config>>,
}

impl ConfigRebuild {
    pub(super) fn run(
        self: Box<Self>,
    ) -> impl Future<Output = Result<Box<(Config, LocalSettings)>>> {
        // Keep the rebuild frame out of the navigation continuation's frame.
        Box::pin(async move {
            let config = match config_persistence::build_config_on_runtime_worker(
                self.builder,
                self.network,
                format!("Failed to rebuild config for cwd {}", self.cwd.display()),
            )
            .await
            {
                Ok(config) => config,
                Err(error) => match self.fallback {
                    Some(config) => {
                        tracing::warn!(%error, cwd = %self.cwd.display(),
                            "failed to rebuild config for same-cwd resume; using current in-memory config");
                        return Ok(Box::new((*config, self.settings)));
                    }
                    None => return Err(error),
                },
            };
            let settings = self.settings.reloaded(&config);
            Ok(Box::new((config, settings)))
        })
    }
}

pub(super) struct ScopedResumeConfig {
    builder: ConfigBuilder,
    network: codex_http_client::NetworkPolicy,
    additional_dirs: Vec<PathBuf>,
}

impl ScopedResumeConfig {
    pub(super) async fn run(self: Box<Self>) -> Result<Box<Config>> {
        let scoped = config_persistence::build_config_on_runtime_worker(
            self.builder,
            self.network,
            "Failed to resolve --approve-for-me for the selected conversation".into(),
        )
        .await?;
        if let Some(warning) = crate::add_dir_warning_message(
            &self.additional_dirs,
            &scoped.permissions.effective_permission_profile(),
            scoped.cwd.as_path(),
        ) {
            color_eyre::eyre::bail!("Error adding directories: {warning}");
        }
        Ok(Box::new(scoped))
    }
}

impl App {
    pub(super) fn capture_resume_preset(
        &self,
        deferred: &DeferredResumePreset,
        cwd: PathBuf,
    ) -> Result<Box<ScopedResumeConfig>> {
        let mut overrides = self.harness_overrides.clone();
        overrides.cwd = Some(cwd);
        if deferred.preset.overrides_root_permissions {
            overrides.sandbox_mode = None;
            overrides.approval_policy = None;
        }
        let additional_dirs = overrides.additional_writable_roots.clone();
        let parsed = deferred
            .preset
            .config
            .parse_overrides()
            .map_err(color_eyre::Report::msg)?;
        let builder = ConfigBuilder::default()
            .codex_home(self.config.codex_home.to_path_buf())
            .cli_overrides(parsed)
            .harness_overrides(overrides)
            .loader_overrides(self.loader_overrides.clone())
            .cloud_config_bundle(self.cloud_config_bundle.clone())
            .strict_config(deferred.strict_config);
        Ok(Box::new(ScopedResumeConfig {
            builder,
            network: self.config.application_network_policy.clone(),
            additional_dirs,
        }))
    }

    pub(super) fn capture_config_rebuild(
        &self,
        cwd: PathBuf,
        current_cwd: Option<&Path>,
    ) -> Box<ConfigRebuild> {
        Box::new(ConfigRebuild {
            builder: self.config_builder_for_cwd(cwd.clone()),
            network: self.config.application_network_policy.clone(),
            fallback: current_cwd
                .is_some_and(|current| !crate::session_resume::cwds_differ(current, &cwd))
                .then(|| Box::new(self.config.clone())),
            cwd,
            settings: self.local_settings.clone(),
        })
    }

    pub(super) fn apply_navigation_config_refresh(
        &mut self,
        result: Result<Box<(Config, LocalSettings)>>,
        action: &str,
    ) {
        if let Err(error) = result.and_then(|projected| self.install_refreshed_config(projected.0))
        {
            tracing::warn!(%error, action,
                "failed to refresh config before thread transition; continuing with current in-memory config");
        }
    }
}
