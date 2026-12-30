//! Interactive recency is backend state. Merely resolving a draft has no write path.

use super::CodexThread;
use super::JSONRPCErrorError;
use super::ThreadConfigSnapshot;
use super::claude_account_controller::ClaudeAccountController;
use super::invalid_request;
use codex_app_server_protocol::DraftBinding;
use codex_app_server_protocol::DraftModel;
use codex_app_server_protocol::DraftReadResponse;
use codex_core::config::Config;
use codex_model_provider_info::ModelProviderAdapter;
use std::io;
use std::path::Path;
use tempfile::NamedTempFile;

const FILE: &str = "new-chat.json";

pub(super) async fn read(home: &Path) -> io::Result<DraftReadResponse> {
    match tokio::fs::read(home.join(FILE)).await {
        Ok(bytes) => {
            let mut draft: DraftReadResponse = serde_json::from_slice(&bytes)?;
            if codex_http_client::disclosure::grant_directory().is_some() {
                draft.accounts.clear();
            }
            Ok(draft)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(DraftReadResponse::default()),
        Err(error) => Err(error),
    }
}

pub(super) async fn remember(
    home: &Path,
    provider: &str,
    account_id: Option<&str>,
    model: Option<DraftModel>,
) -> io::Result<()> {
    let shared = codex_http_client::disclosure::grant_directory().is_some();
    if shared && model.is_none() {
        return Ok(());
    }
    let lock = codex_config::lock_account_preferences(home).await?;
    let mut next = read(home).await?;
    if let Some(model) = model {
        next.model = Some(model);
    }
    if let Some(id) = account_id.filter(|_| !shared) {
        next.accounts.insert(provider.to_owned(), id.to_owned());
    } else {
        next.accounts.remove(provider);
    }
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        let _lock = lock;
        let file = NamedTempFile::new_in(&home)?;
        serde_json::to_writer(&file, &next)?;
        file.as_file().sync_all()?;
        file.persist(home.join(FILE))?;
        Ok(())
    })
    .await?
}

pub(super) fn scope_provider(config: &mut Config, id: &str) -> Result<(), JSONRPCErrorError> {
    match config.model_provider.adapter {
        ModelProviderAdapter::OpenaiCompatible if config.model_provider.requires_openai_auth => (),
        ModelProviderAdapter::OpenaiCompatible => {
            return Err(invalid_request("This provider does not use a saved login."));
        }
        ModelProviderAdapter::ClaudeSubscription => {
            let account = ClaudeAccountController::new(config)
                .validate_selection(id)
                .map_err(|error| invalid_request(error.to_string()))?;
            config.wrangler.default_claude_account = Some(account.to_string());
        }
        ModelProviderAdapter::OpenRouter => {
            let key = id
                .parse::<codex_protocol::KeyName>()
                .map_err(invalid_request)?;
            if !config.wrangler.openrouter.key_files.contains_key(&key) {
                return Err(invalid_request("OpenRouter key is not saved."));
            }
            config.wrangler.openrouter.default_key = Some(key);
        }
    }
    Ok(())
}

pub(super) struct FirstSubmission;

pub(super) fn binding(thread: &CodexThread, snapshot: &ThreadConfigSnapshot) -> DraftBinding {
    let account_id = if snapshot.requires_openai_auth {
        let auth = thread.auth_manager();
        auth.is_account_scoped()
            .then(|| auth.selected_account_id())
            .flatten()
    } else {
        thread.committed_provider_account_id()
    };
    DraftBinding { account_id }
}

pub(super) async fn accepted(thread: &CodexThread) {
    if thread
        .thread_extension_data()
        .remove::<FirstSubmission>()
        .is_none()
    {
        return;
    }
    let snapshot = thread.config_snapshot().await;
    let payer = binding(thread, &snapshot);
    let config = thread.config().await;
    let model = DraftModel {
        provider: snapshot.model_provider_id.clone(),
        model: snapshot.model,
        effort: snapshot.reasoning_effort,
        service_tier: snapshot.service_tier,
        transport: snapshot.openrouter_transport,
    };
    if let Err(error) = remember(
        &config.codex_home,
        &snapshot.model_provider_id,
        payer.account_id.as_deref(),
        Some(model),
    )
    .await
    {
        tracing::warn!(%error, "Cannot remember new chat settings");
    }
}
