use super::*;
use crate::context::world_state::test_support::render_section_cases;
use codex_models_manager::model_info::model_info_from_slug;
use codex_prompts::ResolvedModelMessages;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::models::ContentItem;
use codex_protocol::models::PermissionProfile;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ApprovalMessages;
use codex_protocol::openai_models::ModelMessages;
use codex_protocol::openai_models::PermissionMessages;
use codex_protocol::protocol::AskForApproval;
use codex_protocol_test_support::ContentItemTestExt;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;

#[test]
fn snapshots() {
    use PreviousSectionState::Absent;
    use PreviousSectionState::Known;
    use PreviousSectionState::Unknown;

    let read_only = permissions_state(PermissionProfile::read_only(), AskForApproval::OnRequest);
    let full_access = permissions_state(PermissionProfile::Disabled, AskForApproval::OnRequest);
    let never_ask = permissions_state(PermissionProfile::read_only(), AskForApproval::Never);
    let scoped = PermissionsState::new(
        BTreeMap::from([
            (Some("A".to_string()), read_only.descriptions[&None].clone()),
            (
                Some("B".to_string()),
                full_access.descriptions[&None].clone(),
            ),
        ]),
        /*per_environment*/ true,
    );
    let only_a = PermissionsState::new(
        BTreeMap::from([(Some("A".to_string()), read_only.descriptions[&None].clone())]),
        /*per_environment*/ true,
    );
    let fallback = PermissionsState::new(
        read_only.descriptions.clone(),
        /*per_environment*/ true,
    );

    insta::assert_snapshot!(render_section_cases(&[
        (Absent, Absent),
        (Absent, Known(&read_only)),
        (Known(&read_only), Known(&read_only)),
        (Known(&read_only), Known(&full_access)),
        (Known(&read_only), Known(&never_ask)),
        (Unknown, Known(&read_only)),
        (Known(&read_only), Known(&only_a)),
        (Known(&scoped), Known(&only_a)),
        (Known(&only_a), Known(&only_a)),
        (Known(&only_a), Known(&fallback)),
        (Known(&only_a), Known(&read_only)),
    ]));
}

#[cfg(unix)]
#[test]
fn permission_description_survives_unresolvable_workspace_metadata() -> anyhow::Result<()> {
    use codex_protocol::permissions::FileSystemPolicyProjection;
    use codex_protocol::permissions::NetworkSandboxPolicy;
    use codex_utils_absolute_path::AbsolutePathBuf;

    let temp = tempfile::tempdir()?;
    let cwd = temp.path().canonicalize()?;
    let root = AbsolutePathBuf::from_absolute_path(cwd.join("output"))?;
    std::fs::create_dir(&root)?;
    let profile = PermissionProfile::workspace_write_with(
        std::slice::from_ref(&root),
        NetworkSandboxPolicy::Restricted,
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let describe = || {
        PermissionDescription::new(
            &profile,
            AskForApproval::OnRequest,
            ApprovalPromptContext::new(ApprovalsReviewer::User, ResolvedModelMessages::bundled()),
            &cwd,
            /*paths*/ None,
            /*exec_permission_approvals_enabled*/ false,
            /*request_permissions_tool_enabled*/ false,
        )
    };
    let before = describe();
    // The link chain exceeds the launcher's limit, even though the configured grant is unchanged.
    std::os::unix::fs::symlink("0", root.join(".codex"))?;
    const EXCESSIVE_LINK_COUNT: usize = 41;
    for i in 0..EXCESSIVE_LINK_COUNT {
        std::os::unix::fs::symlink((i + 1).to_string(), root.join(i.to_string()))?;
    }
    assert!(
        profile
            .file_system_sandbox_policy()
            .resolve_for_enforcement(&cwd, FileSystemPolicyProjection::Native)
            .is_err()
    );
    let after = describe();
    assert!(
        profile
            .file_system_sandbox_policy()
            .configured_writable_roots_with_cwd(&cwd)
            .contains(&root)
    );
    // The environment block alone lists writable roots.
    assert!(
        !after
            .instructions
            .body()
            .expect_text()
            .contains(root.to_str().unwrap())
    );
    assert_eq!(after.instructions.body(), before.instructions.body());
    assert_eq!(after.fingerprint, before.fingerprint);
    assert!(
        profile
            .file_system_sandbox_policy()
            .get_writable_roots_with_cwd(&cwd)
            .iter()
            .any(|grant| grant.root == root)
    );
    Ok(())
}

#[test]
fn legacy_snapshot_deserializes_and_only_suppresses_matching_full_permissions() {
    use super::super::WorldState;
    use super::super::WorldStateSnapshot;

    let read_only = permissions_state(PermissionProfile::read_only(), AskForApproval::OnRequest);
    let full_access = permissions_state(PermissionProfile::Disabled, AskForApproval::OnRequest);
    let current_hash = WorldStateHash::from_fragment(&full_access.descriptions[&None].instructions);
    let stale_hash = WorldStateHash::from_fragment(&read_only.descriptions[&None].instructions);
    let expected_permissions = full_access.descriptions[&None].instructions.render();
    let retained =
        ContextualUserFragment::into(full_access.descriptions[&None].instructions.clone());
    let mut world_state = WorldState::default();
    world_state.add_section(full_access);

    // Both persisted schemas must suppress unchanged instructions without retaining prefixes.
    for (matching, stale) in [
        (json!(current_hash), json!(stale_hash)),
        (
            json!({ "instructions": current_hash, "approved_command_prefixes": [["touch"]] }),
            json!({ "instructions": stale_hash, "approved_command_prefixes": [["touch"]] }),
        ),
    ] {
        let matching: WorldStateSnapshot =
            serde_json::from_value(json!({ "permissions": matching }))
                .expect("persisted world-state snapshot should deserialize");
        let stale: WorldStateSnapshot = serde_json::from_value(json!({ "permissions": stale }))
            .expect("persisted world-state snapshot should deserialize");
        assert!(
            world_state
                .render_history_fragment_diff(Some(&matching), std::slice::from_ref(&retained))
                .1
                .is_empty()
        );
        assert_eq!(
            world_state
                .render_history_fragment_diff(Some(&stale), std::slice::from_ref(&retained))
                .1
                .into_iter()
                .map(|fragment| fragment.render())
                .collect::<Vec<_>>(),
            vec![expected_permissions.clone()]
        );
    }
}

#[test]
fn persisted_permissions_are_detected_inside_bundled_developer_messages() {
    let state = permissions_state(PermissionProfile::read_only(), AskForApproval::OnRequest);
    let retained = ContextualUserFragment::into(state.descriptions[&None].instructions.clone());
    let mut world_state = super::super::WorldState::default();
    world_state.add_section(state);
    let snapshot = world_state.render_full().0;
    let mut bundled_retained = retained.clone();
    let ResponseItem::Message { content, .. } = &mut bundled_retained else {
        panic!("permissions should render as a message");
    };
    content.insert(
        0,
        ContentItem::InputText {
            text: "Other developer instructions.".to_string(),
        },
    );

    assert_eq!(
        world_state
            .render_history_fragment_diff(/*previous*/ None, std::slice::from_ref(&retained))
            .1
            .len(),
        1,
    );
    assert_eq!(
        world_state
            .render_history_fragment_diff(Some(&snapshot), &[])
            .1
            .len(),
        1,
    );
    assert!(
        world_state
            .render_history_fragment_diff(Some(&snapshot), &[bundled_retained])
            .1
            .is_empty()
    );
}

fn permissions_state(
    permission_profile: PermissionProfile,
    approval_policy: AskForApproval,
) -> PermissionsState {
    let approval_messages = ApprovalMessages {
        on_request: Some("Ask for approval.".into()),
        on_request_auto_review: None,
        never: None,
        unless_trusted: None,
        granular: None,
        ..Default::default()
    };
    let permission_messages = PermissionMessages {
        danger_full_access: Some("Full access.".into()),
        workspace_write: Some("Workspace write.".into()),
        read_only: Some("Read only.".into()),
        approved_prefixes: None,
        ..PermissionMessages::default()
    };
    let mut model = model_info_from_slug("test-model");
    model.model_messages = Some(ModelMessages {
        approvals: Some(approval_messages),
        permissions: Some(permission_messages),
        ..Default::default()
    });
    let model_messages = ResolvedModelMessages::from_model(&model);
    let approval_context = ApprovalPromptContext::new(ApprovalsReviewer::User, model_messages);
    let description = PermissionDescription::new(
        &permission_profile,
        approval_policy,
        approval_context,
        Path::new("/workspace"),
        /*paths*/ None,
        /*exec_permission_approvals_enabled*/ false,
        /*request_permissions_tool_enabled*/ false,
    );
    PermissionsState::new(
        BTreeMap::from([(None, description)]),
        /*per_environment*/ false,
    )
}
