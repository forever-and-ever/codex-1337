use super::*;
use crate::session::tests::make_session_and_context_with_rx;
use codex_protocol::models::PermissionProfile;
use pretty_assertions::assert_eq;
use std::sync::Arc;

#[tokio::test]
async fn direct_reads_require_the_same_authority_after_queueing() -> anyhow::Result<()> {
    if !crate::chatgpt_delegate::isolated_fixture().await? {
        return Ok(());
    }
    let (_, mut turn, _) = Box::pin(make_session_and_context_with_rx()).await;
    let grants = tempfile::tempdir()?;
    let file = grants.path().join("enrollment.json");
    std::fs::write(
        &file,
        json!({"credentials":[{"kind":"openrouter","sha256":"0".repeat(64)}]}).to_string(),
    )?;
    disclosure::install_worker(
        grants.path().to_path_buf(),
        br#"{"chatgpt":false,"claude":false,"openrouter":true}"#,
    )?;
    assert!(!disclosure::allows(disclosure::Channel::ChatgptSearch));
    let mutable = Arc::get_mut(&mut turn).unwrap();
    mutable.initial_environments = crate::environment_selection::TurnEnvironmentSnapshot::default();
    let config = Arc::make_mut(&mut mutable.config);
    config
        .permissions
        .set_permission_profile(PermissionProfile::Disabled)?;
    config.web_search_mode.set(WebSearchMode::Live)?;
    assert!(available(&turn));

    let example = "https://example.org/page";
    let proposal = |second: &str| {
        Open {
            urls: vec![example.into(), second.into()],
        }
        .validate(&turn)
    };
    for forbidden in [
        example,
        "https://u:p@example.org/",
        "http://127.0.0.1/",
        "https://api.openai.com/",
    ] {
        assert!(proposal(forbidden).is_err());
    }
    let expanded = format!("https://example.org/{}", "{".repeat(300));
    assert!(proposal(&expanded).is_err());
    let batch = proposal("https://example.org/other")?;
    assert_eq!(batch.0.len(), 2);
    std::fs::remove_file(&file)?;
    let results = batch.fetch(&turn.config.application_network_policy).await;
    assert!(matches!(
        results.as_slice(),
        [Err("Page access denied"), Err("Page access denied")]
    ));
    assert!(!available(&turn));
    Ok(())
}
