use std::collections::HashSet;
use std::sync::Arc;

use super::CachedMcpBinding;
use super::McpBinding;
use super::PublishedMcpRuntime;
use crate::McpServerKey;
use crate::connection_manager::boundary;

#[tracing::instrument(
    name = "mcp.binding.capture",
    skip_all,
    fields(cache_hit, catalog_reused)
)]
pub(super) async fn binding_from_published_runtime(
    current: Arc<PublishedMcpRuntime>,
    model: Option<&str>,
    required_servers: &[McpServerKey],
    required_plugins: &HashSet<String>,
    mode: crate::client_tool_catalog::CatalogReadMode,
) -> Option<Arc<McpBinding>> {
    let config = Arc::clone(current.config.as_ref()?);
    let mut stable_catalog_revisions =
        boundary::catalog_revisions(&current.connections, required_servers, required_plugins).await;
    let mut catalog = None;
    if let Some(catalog_revisions) = &stable_catalog_revisions {
        let cached = tracing::info_span!("mcp.binding.cache_lock_wait").in_scope(|| {
            current
                .cached_binding
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let Some(cached) = cached.as_ref()
            && &cached.catalog_revisions == catalog_revisions
            && cached.model.as_deref() == model
        {
            if let Some(binding) = cached.binding.upgrade() {
                tracing::Span::current().record("cache_hit", true);
                return Some(binding);
            }
            catalog = Some(Arc::clone(&cached.catalog));
        }
    }

    let binding = if let (Some(catalog), Some(revisions)) = (catalog, &stable_catalog_revisions)
        && let Some(binding) = current
            .connections
            .rebind_catalog(
                catalog,
                revisions,
                &config,
                current.plugins_available,
                required_servers,
                required_plugins,
            )
            .await
    {
        tracing::Span::current().record("cache_hit", true);
        tracing::Span::current().record("catalog_reused", true);
        binding
    } else {
        tracing::Span::current().record("cache_hit", false);
        // Keep the instrumented catalog fan-out out of callers' future layouts.
        let (binding, cacheable) = Box::pin(boundary::capture_for_model(
            &current.connections,
            mode,
            model,
            config,
            current.plugins_available,
            required_servers,
            required_plugins,
        ))
        .await;
        // A notification may have prevented the initial cache hit. A
        // refresh can publish the captured listing if every source is
        // still live at that exact revision. Never infer this for a
        // dormant declaration: require equal keys on both sides instead.
        if !cacheable {
            return Some(Arc::new(binding));
        }
        let Some(after) =
            boundary::catalog_revisions(&current.connections, required_servers, required_plugins)
                .await
        else {
            return Some(Arc::new(binding));
        };
        if stable_catalog_revisions.as_ref() != Some(&after) && !binding.matches_sources(&after) {
            return Some(Arc::new(binding));
        }
        stable_catalog_revisions = Some(after);
        binding
    };
    let binding = Arc::new(binding);
    if let Some(catalog_revisions) = stable_catalog_revisions {
        let mut cached = current
            .cached_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cached.as_ref()
            && cached.catalog_revisions == catalog_revisions
            && cached.model.as_deref() == model
            && let Some(binding) = cached.binding.upgrade()
        {
            return Some(binding);
        }
        *cached = Some(CachedMcpBinding {
            model: model.map(str::to_owned),
            catalog_revisions,
            catalog: Arc::clone(&binding.catalog),
            binding: Arc::downgrade(&binding),
        });
    }
    Some(binding)
}
