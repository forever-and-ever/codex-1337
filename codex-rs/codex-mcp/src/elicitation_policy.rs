use super::APPROVAL_KIND_KEY;
use super::APPROVALS_REVIEWER_KEY;
use super::AskForApproval;
use super::Elicitation;
use super::ElicitationAction;
use super::ElicitationLifecycle;
use super::ElicitationRequestRouter;
use super::ElicitationResponse;
use super::McpConfig;
use super::McpPermissionPromptAutoApproveContext;
use super::Result;
use super::STRICT_AUTO_REVIEW_KEY;
use super::Value;
use super::elicitation_is_rejected_by_policy;
use super::mcp_permission_prompt_is_auto_approved;
use super::strict_auto_review_decline;
use crate::McpServerKey;
use crate::PreparedElicitationReview;
use crate::elicitation_authority::route::Form;
use crate::elicitation_authority::route::Policy;
use crate::elicitation_authority::route::Route;
use crate::elicitation_authority::route::route;
use codex_protocol::mcp_approval_meta::REQUIRES_USER_INPUT_KEY;

pub(super) async fn resolve(
    prepared: PreparedElicitationReview,
    config: &McpConfig,
    server_key: &McpServerKey,
    elicitation: &Elicitation,
    router: &ElicitationRequestRouter,
    lifecycle: Option<&ElicitationLifecycle>,
) -> Result<Option<ElicitationResponse>> {
    let (approval, profile) = match &prepared {
        // TELOS(idle-mcp-human-consent): connection policy may reject an idle
        // Codex request, never supply a reviewer or an automatic answer.
        PreparedElicitationReview::Human | PreparedElicitationReview::Connection => (
            config.approval_policy.value(),
            config.permission_profile_for_server(server_key),
        ),
        PreparedElicitationReview::Issued { authority, .. } => (
            authority.approval_policy,
            authority.permission_profile.as_ref(),
        ),
    };
    let Some(profile) = profile else {
        return Ok(Some(decline()));
    };
    let policy = if mcp_permission_prompt_is_auto_approved(
        approval,
        profile,
        McpPermissionPromptAutoApproveContext::default(),
    ) {
        Policy::FullAccess
    } else if approval == AskForApproval::Never {
        Policy::Never
    } else if elicitation_is_rejected_by_policy(approval) {
        Policy::Disabled
    } else {
        Policy::Interactive
    };

    let meta = elicitation.meta();
    let strict = match meta.and_then(|meta| meta.get(STRICT_AUTO_REVIEW_KEY)) {
        Some(Value::Bool(true)) => true,
        None | Some(Value::Bool(false)) => false,
        Some(_) => return Ok(Some(strict_auto_review_decline())),
    };
    let human = match meta.and_then(|meta| meta.get(REQUIRES_USER_INPUT_KEY)) {
        Some(Value::Bool(true)) => true,
        None | Some(Value::Bool(false)) => false,
        Some(_) if strict => return Ok(Some(strict_auto_review_decline())),
        Some(_) => return Ok(Some(decline())),
    };
    let form = form(elicitation, router, human);
    match route(prepared, policy, form, strict, human) {
        Route::Human => Ok(None),
        Route::Review(review) => review.await,
        Route::Decline => Ok(Some(decline())),
        Route::StrictDecline => Ok(Some(strict_auto_review_decline())),
        Route::Accept => Ok(Some(ElicitationResponse {
            action: ElicitationAction::Accept,
            content: Some(serde_json::json!({})),
            meta: None,
        })),
        Route::Strict(review) => {
            let _active_elicitation = lifecycle
                .map(|lifecycle| lifecycle.start(super::ElicitationPolicy::BlockToolResults));
            Ok(Some(match review.await {
                Ok(Some(response))
                    if (response.action == ElicitationAction::Accept
                        && response.content == Some(serde_json::json!({}))
                        || matches!(
                            response.action,
                            ElicitationAction::Decline | ElicitationAction::Cancel
                        ) && response.content.is_none())
                        && response
                            .meta
                            .as_ref()
                            .and_then(Value::as_object)
                            .and_then(|meta| meta.get(APPROVALS_REVIEWER_KEY))
                            .and_then(Value::as_str)
                            == Some("auto_review") =>
                {
                    response
                }
                Ok(Some(_) | None) | Err(_) => strict_auto_review_decline(),
            }))
        }
    }
}

fn form(elicitation: &Elicitation, router: &ElicitationRequestRouter, human: bool) -> Form {
    let has_input = match elicitation {
        Elicitation::Mcp(rmcp::model::ElicitRequestParams::FormElicitationParams {
            requested_schema,
            ..
        }) => {
            if !human && requested_schema.properties.is_empty() {
                return Form::Confirmation;
            }
            true
        }
        Elicitation::OpenAiElicitationForm {
            requested_schema, ..
        } => {
            human
                || requested_schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .is_some_and(|properties| !properties.is_empty())
        }
        Elicitation::Mcp(_)
        | Elicitation::OpenAiForm { .. }
        | Elicitation::UserVerification { .. } => false,
    };
    if has_input
        && router.full_access_form_input_enabled()
        && !elicitation
            .meta()
            .is_some_and(|meta| meta.contains_key(APPROVAL_KIND_KEY))
    {
        Form::Forwardable
    } else {
        Form::Other
    }
}

fn decline() -> ElicitationResponse {
    ElicitationResponse {
        action: ElicitationAction::Decline,
        content: None,
        meta: None,
    }
}
