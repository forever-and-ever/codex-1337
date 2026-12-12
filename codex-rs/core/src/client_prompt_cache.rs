//! Passive estimates use only completed conversation requests.
use crate::client::ModelClient;
use crate::responses_metadata::CodexResponsesMetadata;
use crate::responses_metadata::CodexResponsesRequestKind;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::AnthropicCacheTtl;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::TokenUsage;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;
use std::time::SystemTime;
use tokio::time::Instant;

/// A conversation request that completed with usage.
pub struct CompletedRequest {
    /// The invalidation epoch observed at dispatch; a later invalidation makes this stale.
    pub epoch: u64,
    pub started: RequestStart,
    pub lifetime: Duration,
    pub usage: TokenUsage,
}

pub trait PromptCacheObserver: Send + Sync + Debug {
    fn epoch(&self, thread: ThreadId) -> u64;
    fn invalidate(&self, thread: ThreadId);
    fn completed(&self, thread: ThreadId, request: CompletedRequest);
}

/// Installs one app-server-owned observer before the manager starts any threads.
pub trait PromptCacheManager {
    fn with_prompt_cache_observer(self, observer: Arc<dyn PromptCacheObserver>) -> Self;
}

/// What a conversation request reports once it completes.
pub(crate) struct Dispatch {
    observer: Arc<dyn PromptCacheObserver>,
    thread: ThreadId,
    epoch: u64,
    started: RequestStart,
    lifetime: Duration,
}

impl Dispatch {
    pub(crate) fn completed(self, usage: &TokenUsage) {
        self.observer.completed(
            self.thread,
            CompletedRequest {
                epoch: self.epoch,
                started: self.started,
                lifetime: self.lifetime,
                usage: usage.clone(),
            },
        );
    }
}

impl ModelClient {
    pub(crate) fn bind_prompt_cache_observer(
        &self,
        observer: Option<Arc<dyn PromptCacheObserver>>,
    ) {
        if let Some(observer) = observer {
            assert!(
                self.prompt_cache_observer.set(observer).is_ok(),
                "one prompt-cache observer per runtime"
            );
        }
    }

    pub(crate) fn invalidate_prompt_cache(&self) {
        if let Some(observer) = self.prompt_cache_observer.get() {
            observer.invalidate(self.state.thread_id);
        }
    }

    pub(crate) fn anthropic_cache_ttl(
        &self,
        model: &ModelInfo,
        effort: Option<&ReasoningEffort>,
    ) -> AnthropicCacheTtl {
        self.anthropic_prompt_cache.resolve(
            &model.slug,
            effort.or(model.default_reasoning_level.as_ref()),
        )
    }

    /// Only conversation inference refreshes the estimate, not compaction or connection prewarm.
    pub(crate) fn prompt_cache_dispatch(
        &self,
        model: &ModelInfo,
        effort: Option<&ReasoningEffort>,
        metadata: &CodexResponsesMetadata,
    ) -> Option<Dispatch> {
        let observer = self.prompt_cache_observer.get()?;
        if !matches!(metadata.request_kind, Some(CodexResponsesRequestKind::Turn)) {
            return None;
        }
        // Retention follows the configured provider, not the shared Responses wire format.
        let lifetime = if self.uses_claude_subscription() {
            match self.anthropic_cache_ttl(model, effort) {
                AnthropicCacheTtl::FiveMinutes => Duration::from_mins(5),
                AnthropicCacheTtl::OneHour => Duration::from_hours(1),
            }
        } else if self.state.provider.info().is_openai() {
            Duration::from_mins(30)
        } else {
            return None;
        };
        Some(Dispatch {
            observer: Arc::clone(observer),
            thread: self.state.thread_id,
            epoch: observer.epoch(self.state.thread_id),
            started: RequestStart::now(),
            lifetime,
        })
    }
}

/// Cache TTL includes suspend; the second clock also prevents wall-clock rollback from
/// extending a lease. A reversed wall clock conservatively expires it.
#[derive(Clone, Copy, Debug)]
pub struct RequestStart {
    wall: SystemTime,
    monotonic: Instant,
}

impl RequestStart {
    pub fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            monotonic: Instant::now(),
        }
    }

    pub fn wall(self) -> SystemTime {
        self.wall
    }

    pub fn age(self) -> Duration {
        self.monotonic
            .elapsed()
            .max(self.wall.elapsed().unwrap_or(Duration::MAX))
    }
}
