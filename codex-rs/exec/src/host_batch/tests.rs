//! Drive a fresh controller per invocation: both the tool policy and the
//! grant owner are process-wide. Only the login and provider are fixtures.
use std::fs;
use std::os::unix::fs::PermissionsExt;

use anyhow::Context;
use anyhow::Result;
use assert_cmd::Command;
use clap::Parser;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::sse;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::ResponseTemplate;
use wiremock::matchers::path;

use super::HostBatch;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_jobs() -> Result<()> {
    if let Ok(args) = std::env::var("JOB_ARGS") {
        codex_app_server::install_embedded_runtime();
        let mut cli =
            HostBatch::try_parse_from(serde_json::from_str::<Vec<String>>(&args)?)?.prepare()?;
        cli.set_string("openai_base_url", Some(std::env::var("JOB_SERVER")?));
        let paths = codex_arg0::Arg0DispatchPaths {
            codex_self_exe: Some(std::env::current_exe()?),
            ..Default::default()
        };
        return Box::pin(crate::run_main(cli, paths)).await;
    }

    let fixture = TempDir::new()?;
    let root = fixture.path();
    let auth = root.join(".local/bin/codex-sudo");
    fs::create_dir_all(root.join(".local/bin"))?;
    fs::write(
        &auth,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$HOME/receipt\"\ntest -f \"$HOME/approved\"\n",
    )?;
    fs::set_permissions(auth, fs::Permissions::from_mode(0o700))?;
    fs::write(root.join("recipe"), "pkgname=sample")?;
    fs::write(root.join("out"), "")?;
    fs::write(root.join("AGENTS.md"), "unexpected-project-context")?;
    fs::write(
        root.join("schema.json"),
        r#"{"type":"object","properties":{},"additionalProperties":false}"#,
    )?;
    let server = responses::start_mock_server().await;
    Mock::given(path("/v1/alpha/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output": "reviewed", "results": [{"title":"fixture"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let answer = || {
        sse(vec![
            ev_assistant_message("reply", "{}"),
            ev_completed("done"),
        ])
    };
    let calls = responses::mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_function_call("query", "public_search", r#"{"query":"sample"}"#),
                ev_completed("search"),
            ]),
            answer(),
            answer(),
            sse(vec![
                ev_function_call("read", "read_file", r#"{"path":"/files/src"}"#),
                ev_function_call("write", "save_file", r#"{"path":"/files/dst","text":"ok"}"#),
                ev_completed("files"),
            ]),
            answer(),
            sse(vec![
                ev_function_call("view", "host_exec", r#"{"command":"cat /files/src"}"#),
                ev_completed("view"),
            ]),
            answer(),
        ],
    )
    .await;
    let invoke = |args: &[&str]| -> Result<Command> {
        let profile = TempDir::new_in(root)?.keep();
        fs::write(profile.join("auth.json"), r#"{"OPENAI_API_KEY":"dummy"}"#)?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", "host_batch::tests::desktop_jobs", "--nocapture"])
            .current_dir(root)
            .env_clear()
            .env("RUST_MIN_STACK", std::env::var("RUST_MIN_STACK")?)
            .env("PATH", "/usr/bin")
            .env("HOME", root)
            .env("CODEX_HOME", profile)
            .env("JOB_SERVER", format!("{}/v1", server.uri()))
            .env("JOB_ARGS", serde_json::to_string(args)?)
            .write_stdin("Review sample.");
        Ok(command)
    };

    let review = [
        "run",
        "--web-search-only",
        "--skip-git-repo-check",
        "--json",
        "--model=gpt-6.3-astra",
        "-c",
        "model_provider=\"openai\"",
        "-c",
        "cli_auth_credentials_store=\"auto\"",
        "-c",
        "model_reasoning_effort=\"xhigh\"",
        "-c",
        "service_tier=\"priority\"",
        "--output-schema",
        "schema.json",
        "-o",
        "verdict.json",
        "-",
    ];
    invoke(&review)?
        .env("CODEX_DISABLE_TOOLS", "1")
        .assert()
        .failure();
    invoke(&["run", "-c", "model_provider=\"other\""])?
        .assert()
        .failure();
    assert!(calls.requests().is_empty());
    let result = invoke(&review)?.assert().success();
    let events = std::str::from_utf8(&result.get_output().stdout)?;
    // Ignore the test harness's own lines, not any JSON events.
    let records = events
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        records.iter().any(|event| event["type"] == "item.completed"
            && event["item"]["type"] == "web_search"
            && event["item"]["action"]["type"] == "search"
            && event["item"]["results"][0]["title"] == "fixture"),
        "{events}"
    );
    assert_eq!(fs::read_to_string(root.join("verdict.json"))?.trim(), "{}");
    invoke(&["run", "-"])?.assert().success();
    invoke(&["run", "--read", "src=recipe", "--write", "src=out"])?
        .assert()
        .failure();
    invoke(&["run", "--read", "src=recipe", "--write", "dst=recipe"])?
        .assert()
        .failure();
    assert!(!root.join("receipt").exists());

    let files = ["run", "--read", "src=recipe", "--write", "dst=out", "-"];
    invoke(&files)?.assert().failure();
    assert_eq!(calls.requests().len(), 3);
    let receipt = fs::read_to_string(root.join("receipt"))?;
    assert!(receipt.contains("[r] file /files/src") && receipt.contains("[rw] file /files/dst"));
    fs::write(root.join("approved"), "")?;
    invoke(&files)?.assert().success();
    assert_eq!(fs::read_to_string(root.join("receipt"))?, receipt.repeat(2));
    assert_eq!(fs::read_to_string(root.join("out"))?, "ok");
    invoke(&["run", "--read", "src=recipe", "-"])?
        .assert()
        .success();
    let requests = calls.requests();
    assert_eq!(requests.len(), 7);
    for (i, request) in requests.iter().enumerate() {
        let body = request.body_json();
        let encoded = body.to_string();
        assert!(!encoded.contains(root.to_str().context("fixture")?));
        assert!(!encoded.contains("unexpected-project-context"));
        let names = tools(&body)?;
        match i {
            0 | 1 => assert_eq!(names, ["public_search"]),
            2 => assert_eq!(names, [] as [&str; 0]),
            5 | 6 => assert_eq!(names, ["host_exec", "list_access", "read_file"]),
            _ => assert_eq!(
                names,
                ["host_exec", "list_access", "read_file", "save_file"]
            ),
        }
    }
    for (index, call) in [(4, "read"), (6, "view")] {
        assert!(
            requests[index]
                .function_call_output(call)
                .to_string()
                .contains("pkgname=sample")
        );
    }
    Ok(())
}

// Astra can advertise functions inline (Responses Lite) or at top level.
fn tools(body: &Value) -> Result<Vec<&str>> {
    let inline = body["input"]
        .as_array()
        .context("input")?
        .iter()
        .filter(|item| item["type"] == "additional_tools")
        .map(|item| &item["tools"]);
    let mut names = Vec::new();
    for list in body.get("tools").into_iter().chain(inline) {
        for spec in list.as_array().context("tools")? {
            let functions = if spec["type"] == "namespace" {
                assert_eq!(spec["name"], "functions");
                spec["tools"].as_array().context("functions")?.as_slice()
            } else {
                std::slice::from_ref(spec)
            };
            for function in functions {
                assert_eq!(function["type"], "function");
                names.push(function["name"].as_str().context("tool name")?);
            }
        }
    }
    names.sort_unstable();
    Ok(names)
}
