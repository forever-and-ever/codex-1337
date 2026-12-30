//! Choose an admitted reviewer. A verdict is final; only unavailability can advance the route.

use super::GuardianReviewContext;
use crate::agent::child_config::switch_agent_provider;
use crate::chatgpt_delegate::Purpose;
use crate::chatgpt_delegate::uses_chatgpt_login;
use crate::config::Config;
use crate::session::session::Session;
use codex_guardian_reviewer::GuardianReviewError;
use codex_guardian_reviewer::GuardianReviewOutcome;
use codex_guardian_reviewer::ReviewDeadline;
use codex_guardian_reviewer::ReviewModel;
use codex_http_client::disclosure;
use codex_http_client::disclosure::Channel;
use codex_model_provider::DEFAULT_APPROVAL_REVIEW_PREFERRED_MODEL;
use codex_model_provider_info::CLAUDE_SUBSCRIPTION_PROVIDER_ID;
use codex_model_provider_info::ModelProviderAdapter;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_models_manager::manager::RefreshStrategy;
use codex_protocol::ThreadId;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::WarningEvent;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

const REVIEW_DENIED: &str = "No reviewer is authorized for this land.";
const OPENROUTER_REVIEW_LOGIN_REQUIRED: &str =
    "No eligible ChatGPT or Claude login for automatic review.";

#[derive(Clone, Debug)]
pub(crate) struct CapturedReviewer(pub(super) Arc<crate::CapturedProvider>);

impl PartialEq for CapturedReviewer {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_authority(&other.0)
    }
}
impl Eq for CapturedReviewer {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReviewerRoute {
    #[default]
    ParentProvider,
    Unavailable(&'static str),
    ClaudeAutoReview(CapturedReviewer),
    ChatgptAutoReview {
        account_id: String,
        captured: CapturedReviewer,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum QuarantineCause {
    Ineligible,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct ReviewerRouteQuarantine {
    accounts: Mutex<HashMap<String, Instant>>,
    warned: Mutex<HashSet<ThreadId>>,
}

impl ReviewerRouteQuarantine {
    async fn contains(&self, account_id: &str) -> bool {
        let mut accounts = self.accounts.lock().await;
        accounts.retain(|_, until| *until > Instant::now());
        accounts.contains_key(account_id)
    }

    async fn insert(&self, account_id: &str, cause: QuarantineCause) {
        let duration = match cause {
            QuarantineCause::Ineligible => Duration::from_hours(/*hours*/ 1),
            QuarantineCause::Unavailable => Duration::from_mins(/*mins*/ 10),
        };
        self.accounts
            .lock()
            .await
            .insert(account_id.to_owned(), Instant::now() + duration);
    }
}

impl ReviewerRoute {
    pub(crate) async fn resolve(session: &Session, context: &GuardianReviewContext) -> Self {
        let config = &context.turn().config;
        let chatgpt = Purpose::Review.chatgpt();
        if context.encrypted_mcp_call.is_some() {
            return if chatgpt && context.turn().provider.info().is_openai() {
                Self::ParentProvider
            } else {
                Self::Unavailable(REVIEW_DENIED)
            };
        }
        if chatgpt {
            if config.model_provider.adapter == ModelProviderAdapter::OpenaiCompatible {
                return Self::ParentProvider;
            }
            if let Ok(Some(route)) = tokio::time::timeout(
                Duration::from_secs(5),
                Box::pin(Self::chatgpt(session, config)),
            )
            .await
            {
                return route;
            }
        }
        Self::claude(session, config).await.unwrap_or_else(|| {
            if config.model_provider.adapter == ModelProviderAdapter::OpenRouter
                && (chatgpt || Purpose::Review.claude())
            {
                Self::Unavailable(OPENROUTER_REVIEW_LOGIN_REQUIRED)
            } else {
                Self::Unavailable(REVIEW_DENIED)
            }
        })
    }

    async fn chatgpt(session: &Session, config: &Config) -> Option<Self> {
        let borrowed = Box::pin(crate::chatgpt_delegate::borrow_chatgpt(
            session,
            config,
            Purpose::Review,
        ))
        .await
        .ok()?;
        let account_id = borrowed.account_id?;
        if session
            .services
            .local_agent_runtime
            .reviewer_route_quarantine
            .contains(&account_id)
            .await
        {
            return None;
        }
        let models = borrowed
            .manager
            .list_models(
                RefreshStrategy::OnlineIfUncached,
                borrowed.config.http_client_factory(),
            )
            .await;
        models
            .iter()
            .any(|model| model.model == DEFAULT_APPROVAL_REVIEW_PREFERRED_MODEL)
            .then_some(Self::ChatgptAutoReview {
                account_id,
                captured: CapturedReviewer(Arc::new(borrowed.captured)),
            })
    }

    async fn claude(session: &Session, config: &Config) -> Option<Self> {
        if config.model_provider.adapter == ModelProviderAdapter::ClaudeSubscription {
            return Purpose::Review.claude().then_some(Self::ParentProvider);
        }
        let captured = tokio::time::timeout(
            Duration::from_secs(5),
            Box::pin(crate::chatgpt_delegate::borrow_claude(
                session,
                config,
                Purpose::Review,
            )),
        )
        .await
        .ok()??;
        Some(Self::ClaudeAutoReview(CapturedReviewer(Arc::new(captured))))
    }

    /// A retry can arrive with an already chosen route, without passing resolve.
    pub(super) fn admit(&self, parent: ModelProviderAdapter) -> anyhow::Result<()> {
        let channel = match self {
            Self::Unavailable(reason) => anyhow::bail!("{reason}"),
            Self::ChatgptAutoReview { .. } => Channel::ChatgptReview,
            Self::ClaudeAutoReview(_) => Channel::ClaudeReview,
            Self::ParentProvider => match parent {
                ModelProviderAdapter::ClaudeSubscription => Channel::ClaudeReview,
                ModelProviderAdapter::OpenaiCompatible => Channel::ChatgptReview,
                ModelProviderAdapter::OpenRouter => anyhow::bail!(OPENROUTER_REVIEW_LOGIN_REQUIRED),
            },
        };
        anyhow::ensure!(disclosure::allows(channel), REVIEW_DENIED);
        Ok(())
    }

    pub(crate) fn apply(&self, config: &mut Config) {
        match self {
            Self::ChatgptAutoReview { .. } => switch_agent_provider(config, OPENAI_PROVIDER_ID),
            Self::ClaudeAutoReview(_) => {
                switch_agent_provider(config, CLAUDE_SUBSCRIPTION_PROVIDER_ID);
            }
            Self::ParentProvider | Self::Unavailable(_) => {}
        }
    }

    pub(crate) fn credentials(
        &self,
        turn: &crate::session::turn_context::TurnContext,
    ) -> anyhow::Result<crate::CapturedProvider> {
        let captured = match self {
            Self::ChatgptAutoReview { captured, .. } | Self::ClaudeAutoReview(captured) => {
                captured.0.as_ref().clone()
            }
            Self::ParentProvider => turn
                .extension_data
                .get::<crate::CapturedProvider>()
                .ok_or_else(|| {
                    anyhow::anyhow!("Guardian review requires the issuing turn's admitted provider")
                })?
                .as_ref()
                .clone(),
            Self::Unavailable(reason) => anyhow::bail!("{reason}"),
        };
        captured.validate()?;
        Ok(captured)
    }

    pub(crate) async fn resolve_borrowed_model(
        &self,
        context: &GuardianReviewContext,
    ) -> anyhow::Result<(ReviewModel, Arc<codex_models_manager::CatalogModel>)> {
        let mut config = context.turn().config.as_ref().clone();
        self.apply(&mut config);
        let (Self::ChatgptAutoReview { captured, .. } | Self::ClaudeAutoReview(captured)) = self
        else {
            anyhow::bail!("Expected a borrowed reviewer");
        };
        let preferred = captured.0.provider().approval_review_preferred_model();
        captured
            .0
            .validate()
            .map_err(|error| ReviewerRouteUnavailable(error.to_string()))?;
        let manager = captured
            .0
            .models_manager(&config)
            .map_err(|error| ReviewerRouteUnavailable(error.to_string()))?;
        if matches!(self, Self::ClaudeAutoReview(_)) {
            let catalog = manager
                .authoritative_catalog(
                    RefreshStrategy::OnlineIfUncached,
                    config.http_client_factory(),
                )
                .await?;
            anyhow::ensure!(
                catalog
                    .models
                    .iter()
                    .any(|model| model.slug == preferred && model.anthropic.is_some()),
                "Claude reviewer unavailable"
            );
        }
        let available_models = manager
            .model_catalog_with_origins(RefreshStrategy::InMemory, config.http_client_factory())
            .await;
        let mut model = manager
            .get_model_info(preferred, &config.to_models_manager_config())
            .await;
        Arc::make_mut(&mut model.model).auto_review_model_override = None;
        let (review_model, reviewer) = codex_guardian_reviewer::select_review_model(
            &model,
            context.reasoning_effort.as_ref(),
            preferred,
            available_models,
        );
        Ok((review_model, Arc::new(reviewer.unwrap_or(model))))
    }

    pub(crate) fn guard(
        &self,
        session: &Session,
        provider: &ModelProviderInfo,
    ) -> anyhow::Result<()> {
        self.admit(provider.adapter)?;
        if let Self::ChatgptAutoReview { captured, .. } | Self::ClaudeAutoReview(captured) = self {
            captured.0.validate()?;
        }
        if let Self::ClaudeAutoReview(captured) = self {
            anyhow::ensure!(
                session.provider_id == CLAUDE_SUBSCRIPTION_PROVIDER_ID
                    && provider.adapter == ModelProviderAdapter::ClaudeSubscription
                    && session.services.model_client.provider_account_selection()
                        == captured.0.selection(),
                "Claude reviewer login changed before startup"
            );
        }
        if let Self::ChatgptAutoReview { account_id, .. } = self
            && (!uses_chatgpt_login(provider)
                || session.provider_id != OPENAI_PROVIDER_ID
                || session.services.auth_manager.selected_account_id().as_ref() != Some(account_id)
                || !session
                    .services
                    .auth_manager
                    .auth_cached()
                    .is_some_and(|auth| auth.is_chatgpt_auth()))
        {
            anyhow::bail!("OpenAI auto-review login changed before reviewer startup");
        }
        Ok(())
    }

    fn outage(outcome: &GuardianReviewOutcome) -> Option<(QuarantineCause, &'static str)> {
        let GuardianReviewOutcome::Error(error) = outcome else {
            return None;
        };
        Some(match error {
            GuardianReviewError::NoReviewer
            | GuardianReviewError::Cancelled
            | GuardianReviewError::StaleAuthorization => {
                return None;
            }
            GuardianReviewError::Session {
                error_info: Some(CodexErrorInfo::Unauthorized),
                ..
            } => (QuarantineCause::Ineligible, "unauthorized"),
            GuardianReviewError::Session {
                error_info: Some(CodexErrorInfo::UsageLimitExceeded),
                ..
            } => (QuarantineCause::Ineligible, "usage limit"),
            GuardianReviewError::Session {
                error_info:
                    Some(
                        CodexErrorInfo::ServerOverloaded
                        | CodexErrorInfo::InternalServerError
                        | CodexErrorInfo::RateLimitExceeded
                        | CodexErrorInfo::ModelNotFound
                        | CodexErrorInfo::HttpConnectionFailed {
                            http_status_code: None | Some(500..=599),
                        }
                        | CodexErrorInfo::ResponseStreamConnectionFailed {
                            http_status_code: None | Some(500..=599),
                        },
                    ),
                ..
            } => (QuarantineCause::Unavailable, "service unavailable"),
            GuardianReviewError::Timeout => (QuarantineCause::Unavailable, "timeout"),
            GuardianReviewError::Session { .. }
            | GuardianReviewError::PromptBuild { .. }
            | GuardianReviewError::Parse { .. }
            | GuardianReviewError::InputBudgetExceeded => return None,
        })
    }

    pub(crate) async fn fallback(
        &mut self,
        session: &Session,
        context: &GuardianReviewContext,
        outcome: &GuardianReviewOutcome,
        deadline: ReviewDeadline,
    ) -> Option<&'static str> {
        if context.encrypted_mcp_call.is_some() || !Purpose::Review.chatgpt() {
            return None;
        }
        let account = match self {
            Self::ChatgptAutoReview { account_id, .. } => Some(account_id.clone()),
            Self::ParentProvider if uses_chatgpt_login(&context.turn().config.model_provider) => {
                None
            }
            _ => return None,
        };
        let (cause, reason) = Self::outage(outcome)?;
        let quarantine = &session
            .services
            .local_agent_runtime
            .reviewer_route_quarantine;
        if let Some(id) = account {
            quarantine.insert(&id, cause).await;
        }
        if matches!(deadline, ReviewDeadline::At(at) if Instant::now() >= at) {
            return None;
        }
        *self = tokio::select! {
            biased;
            () = deadline.wait() => return None,
            next = Self::claude(session, &context.turn().config) => next?,
        };
        Some(reason)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Reviewer route unavailable: {0}")]
pub(super) struct ReviewerRouteUnavailable(String);

pub(super) async fn run_review_attempt<Run, Attempt>(
    session: &Session,
    context: &GuardianReviewContext,
    deadline: ReviewDeadline,
    route_state: &Mutex<ReviewerRoute>,
    mut run: Run,
) -> (
    GuardianReviewOutcome,
    codex_analytics::GuardianReviewAnalyticsResult,
)
where
    Run: FnMut(ReviewerRoute) -> Attempt,
    Attempt: Future<
        Output = (
            GuardianReviewOutcome,
            codex_analytics::GuardianReviewAnalyticsResult,
        ),
    >,
{
    let mut route = route_state.lock().await.clone();
    if matches!(route, ReviewerRoute::Unavailable(_)) && context.encrypted_mcp_call.is_none() {
        return (
            GuardianReviewOutcome::Error(GuardianReviewError::NoReviewer),
            codex_analytics::GuardianReviewAnalyticsResult::without_session(),
        );
    }
    let mut result = run(route.clone()).await;
    if let Some(reason) = route.fallback(session, context, &result.0, deadline).await {
        *route_state.lock().await = route.clone();
        if matches!(deadline, ReviewDeadline::At(at) if Instant::now() >= at) {
            return result;
        }
        let warn = session
            .services
            .local_agent_runtime
            .reviewer_route_quarantine
            .warned
            .lock()
            .await
            .insert(session.thread_id);
        if warn {
            session.send_event(context.turn(), EventMsg::GuardianWarning(WarningEvent {
                message: format!("Auto-review: OpenAI reviewer unavailable ({reason}); using the Claude reviewer."),
            })).await;
        }
        result = run(route).await;
    }
    // Never turn a denial, changed authorization, timeout or malformed verdict
    // into a new opportunity to approve.
    if context.encrypted_mcp_call.is_none()
        && !matches!(deadline, ReviewDeadline::At(at) if Instant::now() >= at)
        && matches!(
            result.0,
            GuardianReviewOutcome::Error(GuardianReviewError::Session { .. })
        )
        && !codex_guardian_reviewer::should_retry_guardian_review(&result.0)
        && ReviewerRoute::outage(&result.0).is_some()
    {
        result.0 = GuardianReviewOutcome::Error(GuardianReviewError::NoReviewer);
    }
    result
}

#[cfg(test)]
#[path = "reviewer_route_tests.rs"]
mod tests;
