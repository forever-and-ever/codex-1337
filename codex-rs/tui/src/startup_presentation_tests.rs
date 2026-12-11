//! Check first-frame editor and screen settings using the real client configuration loader.

use super::*;
use clap::Parser;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn selected_profile_controls_submit_before_the_first_frame() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.toml"),
        "disable_paste_burst = false\n",
    )?;
    let selected = AbsolutePathBuf::from_absolute_path(home.path().join("work.config.toml"))?;
    let cli = Cli::try_parse_from(["codex"])?;
    for (submit, expected_bindings) in [
        ("[]", Vec::new()),
        ("\"f12\"", vec![crate::key_hint::plain(KeyCode::F(12))]),
    ] {
        std::fs::write(
            &selected,
            // Presentation must not compile the local execution profile.
            format!(
                "default_permissions = \"server-only\"\ndisable_paste_burst = true\n[permissions.server-only]\nextends = \"missing-local-parent\"\n[tui]\nmax_conversation_width = 80\n[tui.keymap.composer]\nsubmit = {submit}\n"
            ),
        )?;
        let presentation = load(
            &cli,
            home.path(),
            LoaderOverrides {
                user_config_path: Some(selected.clone()),
                user_config_profile: Some("work".parse()?),
                ignore_project_config: true,
                ..LoaderOverrides::without_managed_config_for_tests()
            },
            Vec::new(),
            /*config_cwd*/ None,
        )
        .await?;
        assert_eq!(
            (
                presentation.screen.keymap.composer.submit,
                presentation.screen.disable_paste_burst,
                presentation.screen.max_conversation_width,
            ),
            (expected_bindings, true, Some(80)),
        );
    }
    Ok(())
}

#[tokio::test]
async fn first_frame_respects_screen_and_status_line_overrides() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    for (config, args, expected) in [
        ("", vec!["codex"], (true, true, true)),
        (
            "[tui]\nfullscreen_transcript = true\n",
            vec!["codex"],
            (true, true, true),
        ),
        (
            "[tui]\nfullscreen_transcript = false\n",
            vec!["codex"],
            (true, true, true),
        ),
        (
            "[tui]\nstatus_line = []\n",
            vec!["codex"],
            (true, true, false),
        ),
    ] {
        std::fs::write(home.path().join("config.toml"), config)?;
        let cli = Cli::try_parse_from(args)?;
        let presentation = load(
            &cli,
            home.path(),
            LoaderOverrides {
                ignore_project_config: true,
                ..LoaderOverrides::without_managed_config_for_tests()
            },
            Vec::new(),
            /*config_cwd*/ None,
        )
        .await?;
        assert_eq!(
            (
                presentation.screen.use_alt_screen,
                presentation.screen.transcript_mode.is_owned(),
                presentation.screen.status_line_enabled
            ),
            expected,
        );
    }
    Ok(())
}

#[tokio::test]
async fn incompatible_screen_options_fail_before_taking_the_terminal() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    for (config, args) in [
        ("", vec!["codex", "--no-alt-screen"]),
        ("[tui]\nalternate_screen = \"never\"\n", vec!["codex"]),
    ] {
        std::fs::write(home.path().join("config.toml"), config)?;
        let cli = Cli::try_parse_from(args)?;
        let err = load(
            &cli,
            home.path(),
            LoaderOverrides {
                ignore_project_config: true,
                ..LoaderOverrides::without_managed_config_for_tests()
            },
            Vec::new(),
            /*config_cwd*/ None,
        )
        .await
        .err()
        .expect("incompatible terminal config should fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
    Ok(())
}
