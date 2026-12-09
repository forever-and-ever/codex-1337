use super::claude_quota_data;
use crate::clock_format::ClockFormat;
use crate::legacy_core::config::ConfigBuilder;
use crate::status::StatusAccountDisplay;
use crate::status::StatusFieldId;
use crate::status::StatusReport;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use crate::token_usage::TokenUsage;
use chrono::Duration;
use chrono::Local;
use chrono::TimeZone;
use codex_app_server_protocol::AccountQuota;
use codex_app_server_protocol::AccountQuotaModelWindow;
use codex_app_server_protocol::AccountQuotaWindow;
use codex_config::LoaderOverrides;
use tempfile::TempDir;

#[tokio::test]
async fn claude_subscription_refresh_publishes_copyable_quota_windows() {
    let temp_home = TempDir::new().expect("temp home");
    let mut config = ConfigBuilder::default()
        .codex_home(temp_home.path().to_path_buf())
        .loader_overrides(LoaderOverrides::without_managed_config_for_tests())
        .build()
        .await
        .expect("load config");
    config.model_provider_id = "claude_subscription".to_owned();
    config.model_provider = config.model_providers[&config.model_provider_id].clone();
    config.cwd = test_path_buf("/workspace/tests").abs();
    config.workspace_roots = vec![config.cwd.clone()];
    config
        .permissions
        .set_workspace_roots(config.workspace_roots.clone());
    let now = Local
        .with_ymd_and_hms(2024, 1, 2, 3, 4, 5)
        .single()
        .expect("timestamp");
    let account = StatusAccountDisplay::ClaudeSubscription {
        id: Some("claude".to_owned()),
        email: Some("claude@example.com".to_owned()),
    };
    let report = StatusReport::new(
        &config,
        "claude-sonnet-5-5".to_owned(),
        /*confirmed_permissions*/ None,
        /*requires_openai_auth*/ false,
        Some(&config.model_provider_id),
        /*remote_connection*/ None,
        Some(&account),
        /*token_info*/ None,
        &TokenUsage::default(),
        &None,
        /*thread_name*/ None,
        /*forked_from*/ None,
        &[],
        /*_plan_type*/ None,
        now,
        "claude-sonnet-5-5",
        /*collaboration_mode*/ None,
        /*reasoning_effort_override*/ None,
        "<none>".to_owned(),
        /*refreshing_rate_limits*/ true,
        /*session_cwd*/ None,
    );
    let quota = AccountQuota {
        id: "claude".to_owned(),
        email: Some("claude@example.com".to_owned()),
        nickname: None,
        five_hour: Some(AccountQuotaWindow {
            remaining_percent: 75.0,
            resets_at: Some((now + Duration::hours(2)).timestamp()),
        }),
        seven_day: Some(AccountQuotaWindow {
            remaining_percent: 40.0,
            resets_at: Some((now + Duration::days(4)).timestamp()),
        }),
        seven_day_models: vec![AccountQuotaModelWindow {
            model: "Fable".to_owned(),
            window: AccountQuotaWindow {
                remaining_percent: 62.0,
                resets_at: Some((now + Duration::days(4)).timestamp()),
            },
        }],
        captured_at: Some(now.timestamp()),
        retry_after_sec: 300,
        error: None,
    };
    let [overview, ..] = report.tabs(/*width*/ 80);
    assert!(overview.fields.iter().any(|(_, field)| {
        field.id == StatusFieldId::Named("Limits") && field.value == "refreshing…"
    }));

    report.finish_claude_quota_refresh(claude_quota_data(
        Some(&quota),
        now,
        ClockFormat::TwentyFourHour,
    ));
    let [overview, _, session] = report.tabs(/*width*/ 80);
    for (id, value) in [
        (
            StatusFieldId::Primary("codex".to_owned(), Some(300)),
            "75% left (resets 05:04)",
        ),
        (
            StatusFieldId::Secondary("codex".to_owned(), Some(10_080)),
            "40% left (resets 03:04 on 6 Jan)",
        ),
        (
            StatusFieldId::Secondary("claude:Fable".to_owned(), Some(10_080)),
            "62% left (resets 03:04 on 6 Jan)",
        ),
    ] {
        assert!(
            overview
                .fields
                .iter()
                .any(|(_, field)| field.id == id && field.value == value)
        );
    }
    assert!(session.fields.iter().any(|(_, field)| {
        field.id == StatusFieldId::Named("Account")
            && field.value == "Claude subscription · claude@example.com"
    }));
    assert!(report.usage_url().is_none());
}
