//! Holds the attached reviewer through the verdict. New evidence can wait for the next review.
//! Native retries take a new reservation under the original verdict deadline.
use super::super::*;
use super::PreparedApproval;
use crate::guardian::input_budget::PendingReviewContext;
use crate::guardian::review::guardian_review_session_config_for_route;
use crate::guardian::review_session::PreparedVerdictTurn;
use crate::guardian::review_session::ensure_guardian_followup_reminder;
use crate::guardian::review_session::prepare_verdict_session;
use crate::guardian::review_session::review_turn;
use crate::guardian::reviewer_route::ReviewerRoute;
use crate::guardian_review::AttachedReviewer;
use crate::guardian_review::PreparedAssessment;
use crate::guardian_review::ReviewPreparationError;
use crate::guardian_review::ReviewRetrieval;
use codex_guardian_context::ComposedContext;
use codex_guardian_reviewer::GuardianReviewSessionOutcome;
use codex_guardian_reviewer::SessionDisposition;
use codex_guardian_reviewer::should_retry_guardian_review;
use codex_protocol::user_input::UserInput;
use tokio::sync::Mutex;

pub(super) async fn root_history_version(
    parent: &Session,
    reviewer: &dyn AttachedReviewer,
) -> codex_protocol::error::Result<Option<super::RootHistory>> {
    // A hosted worker's authoritative runtime and reset version come from its host.
    if parent.host_guardian_context().is_some() {
        return Ok(parent
            .guardian_root_snapshot()
            .await?
            .as_ref()
            .map(super::root_history_key));
    }
    let Some(root) = reviewer.root_thread().await else {
        return Ok(None);
    };
    Ok(root
        .session
        .guardian_root_history_version()
        .await
        .map(|(id, version)| (id, None, version)))
}

pub(super) struct AttachedApproval {
    provider: Arc<dyn AttachedReviewer>,
    first: Mutex<Option<Reservation>>,
}

struct Reservation {
    authorization: ReviewAuthorization,
    config: GuardianReviewSessionConfig,
    model: Box<dyn PreparedAssessment>,
}

struct RouteConfiguration {
    config: GuardianReviewSessionConfig,
    credentials: crate::CapturedProvider,
}

impl RouteConfiguration {
    async fn resolve(
        parent: &Session,
        context: &GuardianReviewContext,
        route: &ReviewerRoute,
        retrieval: ReviewRetrieval,
    ) -> Result<Self, ReviewPreparationError> {
        let credentials = route
            .credentials(context.turn())
            .map_err(|_| ReviewPreparationError::ReviewerUnavailable)?;
        let config = guardian_review_session_config_for_route(parent, context, route, retrieval)
            .await
            .map_err(|_| ReviewPreparationError::ReviewerUnavailable)?;
        Ok(Self {
            config,
            credentials,
        })
    }
}

impl AttachedApproval {
    pub async fn prepare(
        attachment: Arc<dyn AttachedReviewer>,
        authorization: ReviewAuthorization,
        parent: &Arc<Session>,
        context: &GuardianReviewContext,
        route: &ReviewerRoute,
        deadline: ReviewDeadline,
        cancel: &CancellationToken,
    ) -> Result<Self, ReviewPreparationError> {
        let prepare = async {
            // Only a reviewer with admitted credentials may start evidence catch-up.
            let credentials = route
                .credentials(context.turn())
                .map_err(|_| ReviewPreparationError::ReviewerUnavailable)?;
            let provider = attachment;
            let config = guardian_review_session_config_for_route(
                parent,
                context,
                route,
                provider.retrieval(),
            )
            .await
            .map_err(|_| ReviewPreparationError::ReviewerUnavailable)?;
            let reservation = Self::reserve(
                provider.as_ref(),
                authorization,
                parent,
                context,
                RouteConfiguration {
                    config,
                    credentials,
                },
                cancel,
            )
            .await?;
            Ok(Self {
                provider,
                first: Mutex::new(Some(reservation)),
            })
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ReviewPreparationError::Cancelled),
            _ = deadline.wait() => Err(ReviewPreparationError::PreparationTimedOut),
            result = prepare => result,
        }
    }

    async fn reserve(
        provider: &dyn AttachedReviewer,
        authorization: ReviewAuthorization,
        parent: &Arc<Session>,
        context: &GuardianReviewContext,
        RouteConfiguration {
            config,
            credentials,
        }: RouteConfiguration,
        cancel: &CancellationToken,
    ) -> Result<Reservation, ReviewPreparationError> {
        let setup = crate::guardian_review::PreparedGuardianContext::prepare(
            parent.clone(),
            context.clone(),
            config.spawn_config.clone(),
            config.reviewer_header_model.clone(),
            &parent.clone_history().await,
            &config.node_repl_policy,
            credentials,
            /*uses_root_evidence*/ false,
        )
        .await
        .map_err(|_| ReviewPreparationError::ReviewerUnavailable)?;
        let model = provider.prepare(&setup, cancel).await?;
        Ok(Reservation {
            authorization,
            config,
            model,
        })
    }

    pub async fn attempt(
        &self,
        parent: &Arc<Session>,
        approval: &PreparedApproval,
        reasons: &ApprovalRequestReasons,
        authorization: ReviewAuthorization,
        route: &ReviewerRoute,
        deadline: ReviewDeadline,
        cancel: &CancellationToken,
    ) -> (GuardianReviewOutcome, GuardianReviewAnalyticsResult) {
        let root_error = |error: codex_protocol::error::CodexErr| match error.details() {
            super::CodexErrorDetails::Timeout => GuardianReviewSessionOutcome::TimedOut,
            _ => GuardianReviewSessionOutcome::Aborted,
        };
        let mut reservation = None;
        let mut analytics = GuardianReviewAnalyticsResult::without_session();
        let mut usage_at_start = None;
        let prepare = async {
            if approval.root_history
                != root_history_version(parent, self.provider.as_ref())
                    .await
                    .map_err(root_error)?
            {
                return Err(GuardianReviewSessionOutcome::Aborted);
            }
            let first = self.first.lock().await.take();
            let Reservation {
                authorization,
                config,
                model,
            } = match first {
                Some(first) => first,
                None => {
                    let configuration = RouteConfiguration::resolve(
                        parent,
                        &approval.context,
                        route,
                        self.provider.retrieval(),
                    )
                    .await
                    .map_err(|err| GuardianReviewSessionOutcome::PromptBuildFailed(err.into()))?;
                    Self::reserve(
                        self.provider.as_ref(),
                        authorization,
                        parent,
                        &approval.context,
                        configuration,
                        cancel,
                    )
                    .await
                    .map_err(|err| GuardianReviewSessionOutcome::PromptBuildFailed(err.into()))?
                }
            };
            let model = reservation.insert(model);
            let kind = model.session_kind();
            let optional = model.take_optional_inputs();
            let runtime = model.runtime();
            runtime
                .validate_route(&config.reviewer_route, &config.spawn_config.model_provider)
                .map_err(|error| GuardianReviewSessionOutcome::SessionFailed {
                    error,
                    error_info: None,
                    retry_at: None,
                })?;
            analytics = runtime.analytics(
                &config.review_model,
                config.default_reasoning_effort.as_ref(),
                &config.spawn_config.model_provider_id,
                kind,
                model.has_prior_review_context(),
            );
            let action = crate::guardian::prompt::planned_action(
                &approval.request,
                reasons.retry.clone().or_else(|| reasons.approval.clone()),
                Some(&approval.context),
                config.spawn_config.guardian_sync_elastic_budget.as_ref(),
            )
            .map_err(GuardianReviewSessionOutcome::PromptBuildFailed)?;
            let permissions = super::super::super::permissions::for_request(
                &approval.request,
                Some(&approval.context),
            )
            .map_err(GuardianReviewSessionOutcome::PromptBuildFailed)?;
            let action_context = ComposedContext::for_pending_action(
                action,
                permissions.as_ref(),
                config.spawn_config.guardian_context_budgeting(),
                approval.context.native_agent_history_enabled(),
            )
            .map_err(|err| GuardianReviewSessionOutcome::PromptBuildFailed(err.into()))?;
            let request = review_turn(
                parent,
                &approval.context,
                &config.spawn_config,
                &config.review_model,
                // Final admission replaces the turn-start marker with the typed action and permissions.
                vec![UserInput::Text {
                    text: super::super::super::prompt::GUARDIAN_TRANSCRIPT_START.to_owned(),
                    text_elements: Vec::new(),
                }],
                config.deny_threshold_basis_points,
            );
            let turn = PreparedVerdictTurn {
                request,
                evidence: PendingReviewContext {
                    context: action_context,
                    optional,
                    elastic: config.spawn_config.guardian_sync_elastic_budget.clone(),
                },
                node_repl_evidence_sequence: None,
            };
            usage_at_start = Some(runtime.token_usage_baseline().await);
            if model.has_prior_review_context() {
                ensure_guardian_followup_reminder(runtime, config.deny_threshold_basis_points)
                    .await;
            }
            prepare_verdict_session(
                runtime,
                &approval.context,
                approval.category,
                &config.node_repl_policy,
            )
            .await
            .map_err(GuardianReviewSessionOutcome::PromptBuildFailed)?;
            Ok((runtime, authorization, turn))
        };
        let prepared = run_before_review_deadline(deadline, Some(cancel), prepare).await;
        let result = async {
            let (runtime, authorization, turn) = prepared??;
            // Let the runner interrupt and drain the turn before it finalizes a provisional denial.
            let (turn, admitted) = runtime
                .run_sync_verdict(
                    &approval.context,
                    turn,
                    deadline,
                    Some(cancel),
                    &mut analytics,
                )
                .await?;
            let invalidation = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(GuardianReviewSessionOutcome::Aborted),
                _ = deadline.wait() => {
                    if !turn.outcome.is_recovered_denial() {
                        return Err(GuardianReviewSessionOutcome::TimedOut);
                    }
                    None
                }
                invalidation = authorization.invalidation(parent, Some(cancel)) => invalidation,
            };
            if let Some(invalidation) = invalidation {
                analytics.context_changed |= invalidation.context_changed;
                return Err(invalidation.outcome);
            }
            if let GuardianReviewSessionOutcome::Completed(Ok(Some(response))) = &turn.outcome
                && response.assessment().is_ok()
            {
                analytics.verdict_validated_at = Some(std::time::Instant::now());
            }
            Ok((turn.outcome, turn.disposition, admitted.unwrap_or_default()))
        }
        .await;
        let (outcome, disposition, included) =
            result.unwrap_or_else(|outcome| (outcome, SessionDisposition::Discard, 0));
        let Some(model) = reservation else {
            return (outcome.into(), analytics);
        };
        if let Some(start) = usage_at_start {
            model
                .runtime()
                .record_verdict_usage(&start, &mut analytics)
                .await;
        }
        let outcome = GuardianReviewOutcome::from(outcome);
        let disposition = if matches!(outcome, GuardianReviewOutcome::Error(_))
            && !should_retry_guardian_review(&outcome)
        {
            SessionDisposition::Discard
        } else {
            disposition
        };
        model.finish(disposition, included);
        (outcome, analytics)
    }
}
