//! On-request approval text for Code Mode Only sessions. Their `exec_command` takes no
//! `justification` or `prefix_rule`, so the text asks for the bare escalation.

use std::sync::LazyLock;

use super::AUTO_REVIEW_SUFFIX;
use super::ApprovalPromptContext;
use crate::ResolvedMessage;

const LAND: &str = "For commands that need network access outside the sandbox, request approval with `sandbox_permissions: \"require_escalated\"`.";
static LAND_AUTO_REVIEW: LazyLock<String> =
    LazyLock::new(|| format!("{LAND}\n\n{AUTO_REVIEW_SUFFIX}"));

const ON_REQUEST: &str =
    include_str!("../../templates/permissions/approval_policy/cell_on_request.md");
static ON_REQUEST_AUTO_REVIEW: LazyLock<String> =
    LazyLock::new(|| format!("{}\n\n{AUTO_REVIEW_SUFFIX}", ON_REQUEST.trim_end()));

impl ApprovalPromptContext<'_> {
    pub fn for_land(mut self) -> Self {
        self.permission_messages.danger_full_access = ResolvedMessage::Catalog(
            "The land sets file access. Approval cannot extend it. Network access is {{ network_access }}.",
        );
        self.messages.on_request = ResolvedMessage::Catalog(LAND);
        self.messages.on_request_auto_review = ResolvedMessage::Catalog(LAND_AUTO_REVIEW.as_str());
        self
    }

    /// Like catalog text, the cell text is complete: nothing is appended to it.
    pub fn for_cells(mut self) -> Self {
        self.messages.on_request = ResolvedMessage::Catalog(ON_REQUEST);
        self.messages.on_request_auto_review =
            ResolvedMessage::Catalog(ON_REQUEST_AUTO_REVIEW.as_str());
        self
    }
}
