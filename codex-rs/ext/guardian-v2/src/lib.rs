#![cfg_attr(test, recursion_limit = "256")]

use std::sync::Arc;
use std::sync::Weak;

use codex_core::ThreadManager;
use codex_core::config::Config;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_login::AuthManager;

mod async_scorer;
mod sync_reviewer;

pub use sync_reviewer::install as install_reviewer;

/// Installs the guardian contributors into the extension registry.
pub fn install(
    registry: &mut ExtensionRegistryBuilder<Config>,
    auth_manager: Arc<AuthManager>,
    thread_manager: Weak<ThreadManager>,
) {
    if codex_http_client::disclosure::allows(
        codex_http_client::disclosure::Channel::BackgroundReview,
    ) {
        async_scorer::install(registry, auth_manager, thread_manager.clone());
    }
    install_reviewer(registry, thread_manager);
}
