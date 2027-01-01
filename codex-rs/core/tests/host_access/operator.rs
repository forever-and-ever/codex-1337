//! The process owns the admission. Run the positive path in its own terminal
//! with a disposable home and recording approval helper, never a test switch.
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use anyhow::Context;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_install_context::host_session;
use codex_install_context::host_session::Mode;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::user_input::UserInput;
use codex_utils_absolute_path::AbsolutePathBuf;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;

const LOGIN: &str = r#"#!/usr/bin/sh
test "$1" = --authenticate-host && test "$2" = --reason &&
case "$3" in OPERATOR:*) test "$4" = -- && test "$5" = /usr/bin/true && test -e "$HOME/approved" ;; *) exit 1;; esac
"#;

fn in_terminal() -> Result<()> {
    let home = TempDir::new()?;
    let profile = home.path().join(".local/state/codex-lands/operator");
    let bin = home.path().join(".local/bin");
    let bridge = home.path().join(".codex/skills/ask-for-sudo/scripts");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(&profile)?;
    fs::create_dir_all(&bridge)?;
    fs::write(bin.join("codex-sudo"), LOGIN)?;
    fs::set_permissions(bin.join("codex-sudo"), fs::Permissions::from_mode(0o700))?;
    fs::write(
        bridge.join("approval.py"),
        r"import json, sys
print(json.dumps(sys.argv[1:]))
sys.exit(1)
",
    )?;
    let output = Command::new("/usr/bin/script")
        .args([
            "-qec",
            r#"exec "$OPERATOR_FIXTURE" --exact operator::desktop_authority --nocapture"#,
            "/dev/null",
        ])
        .env("OPERATOR_FIXTURE", env::current_exe()?)
        .env("SHELL", "/usr/bin/sh")
        .env("HOME", home.path())
        .env("CODEX_HOME", &profile)
        .env("CODEX_SQLITE_HOME", profile)
        .output()?;
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 passed"),
        "{report}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_authority() -> Result<()> {
    if env::var_os("OPERATOR_FIXTURE").is_none() {
        return in_terminal();
    }
    let home = env::home_dir().context("test home")?;
    assert_eq!(
        fs::read_to_string(home.join(".local/bin/codex-sudo"))?,
        LOGIN
    );
    assert!(host_session::authorize(Mode::Operator, None).is_err());
    assert!(!host_session::active());
    fs::write(home.join("approved"), "")?;
    host_session::authorize(Mode::Operator, None)?;
    let profile = AbsolutePathBuf::from_absolute_path(
        host_session::operator().context("admission")?.profile(),
    )?;
    let server = start_mock_server().await;
    let fixture = test_codex()
        .with_config(move |config| {
            config.codex_home = profile.clone();
            config.sqlite = codex_state::SqliteConfig::new_for_testing(profile);
        })
        .build(&server)
        .await?;
    let call = |id, tool, args: Value| {
        sse(vec![
            ev_response_created(id),
            ev_function_call(id, tool, &args.to_string()),
            ev_completed(id),
        ])
    };
    let finish = |id| {
        sse(vec![
            ev_response_created(id),
            ev_assistant_message(id, "done"),
            ev_completed(id),
        ])
    };
    let argv = json!(["/usr/bin/printf", "%s", "literal; $HOME"]);
    let privileged = json!({"reason":"Fixture", "argv":argv});
    let wire = mount_sse_sequence(&server, vec![
        call("files", "host_exec", json!({"command":"test \"$PWD\" = /work && test -z \"$(ls -A /files)\""})),
        call("admin", "operator_exec", json!({
            "reason": "Check the synthetic device and socket",
            "argv": ["/usr/bin/python3", "-ISB", "-c", "import os,socket,sys; assert not sys.stdin.read(); assert 'CODEX_HOME' not in os.environ and 'OPERATOR_FIXTURE' not in os.environ; assert os.path.isfile(os.environ['HOME'] + '/approved'); assert 'NoNewPrivs:\\t1' in open('/proc/self/status').read(); socket.socket().close(); print(os.getcwd(), os.path.exists('/dev/null'))"]
        })),
        call("sudo", "operator_sudo", privileged.clone()),
        finish("done"),
        call("aside", "operator_sudo", privileged),
        finish("aside_done"),
    ]).await;
    for source in [
        ThreadSource::User,
        ThreadSource::Feature(ThreadSource::TUI_SIDE_CHAT.into()),
    ] {
        let mut options = fixture.start_thread_options().await;
        options.session_source = Some(SessionSource::Cli);
        options.thread_source = Some(source);
        let thread = Box::pin(fixture.thread_manager.start_thread(options))
            .await?
            .thread;
        thread
            .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                text: "Run the fixture.".into(),
                text_elements: Vec::new(),
            }]))
            .await?;
        wait_for_event(&thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
        thread.shutdown_and_wait().await?;
    }
    let requests = wire.requests();
    assert_eq!(requests.len(), 6);
    let output = |id: &str| -> Result<Value> {
        let text = wire
            .function_call_output_text(id)
            .context("missing output")?;
        serde_json::from_str(&text).with_context(|| format!("{id}: {text}"))
    };
    assert_eq!(output("files")?["exit_code"], 0);
    assert_eq!(output("admin")?["output"], "/ True\n");
    let sudo = output("sudo")?;
    assert_eq!(sudo["exit_code"], 1);
    assert_eq!(
        serde_json::from_str::<Value>(sudo["output"].as_str().context("approval")?)?,
        json!([
            "direct",
            "root",
            "Fixture",
            "/usr/bin/printf",
            "%s",
            "literal; $HOME"
        ])
    );
    assert!(
        !wire
            .function_call_output_text("aside")
            .context("aside answer")?
            .contains("direct")
    );
    for (index, request) in requests.iter().enumerate() {
        let body = request.body_json();
        assert!(!body.to_string().contains(home.to_str().context("home")?));
        let tools = body["tools"].as_array().context("tools")?;
        for name in ["operator_exec", "operator_sudo"] {
            assert_eq!(tools.iter().any(|tool| tool["name"] == name), index < 4);
        }
    }
    Ok(())
}
