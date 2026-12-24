use core_test_support::responses;
use core_test_support::test_codex_exec::test_codex_exec;

pub(super) async fn check() -> anyhow::Result<()> {
    let test = test_codex_exec();
    let skill = test.home_path().join("skills").join("private");
    std::fs::create_dir_all(&skill)?;
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: private\ndescription: ambient-catalog\n---\nambient-body",
    )?;
    std::fs::write(test.home_path().join("AGENTS.md"), "ambient-instructions")?;
    let schema = test.cwd_path().join("schema.json");
    std::fs::write(
        &schema,
        r#"{"type":"object","properties":{},"additionalProperties":false}"#,
    )?;
    let server = responses::start_mock_server().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/alpha/search"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({
            "commands": {"search_query": [{"q": "one literal query"}]}
        })))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"output":"literal result"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    // An omitted tool is not necessarily unreachable. Challenge dispatch too,
    // including a function masquerading as a provider-hosted search.
    let requests = responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_function_call("shell", "exec_command", r#"{"cmd":"echo not-run"}"#),
                responses::ev_function_call("shadow", "web_search", "{}"),
                responses::ev_function_call(
                    "mixed",
                    "public_search",
                    r#"{"query":"search","open":[{"ref_id":"https://example.org"}]}"#,
                ),
                responses::ev_function_call(
                    "literal",
                    "public_search",
                    r#"{"query":"one literal query"}"#,
                ),
                responses::ev_completed("tools"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("reply", "{}"),
                responses::ev_completed("done"),
            ]),
        ],
    )
    .await;
    let command = || {
        let mut cmd = test.cmd_with_server(&server);
        cmd.args([
            "run",
            "--web-search-only",
            "--skip-git-repo-check",
            "--output-schema",
        ])
        .arg(&schema)
        .args(["-m", "gpt-5.1", "Review this text: $private"]);
        cmd
    };
    command().env("CODEX_DISABLE_TOOLS", "1").assert().failure();
    #[cfg(target_os = "linux")]
    for reader in [false, true] {
        let mut confined = command();
        confined.env("CODEX_OFFLINE_WORKSPACE", "1");
        if reader {
            confined.env("CODEX_ENCLAVE_READER", "1");
        }
        confined.assert().failure();
    }
    assert!(requests.requests().is_empty());
    command().assert().success();

    let turns = requests.requests();
    assert_eq!(turns.len(), 2);
    for turn in &turns {
        let payload = turn.body_json();
        assert!(!payload.to_string().contains("ambient-"));
        let tools = payload["tools"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing tool list"))?;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "public_search");
        assert_eq!(tools[0]["parameters"]["additionalProperties"], false);
        assert_eq!(payload["text"]["format"]["type"], "json_schema");
    }
    for (call, name) in [("shell", "exec_command"), ("shadow", "web_search")] {
        assert_eq!(
            turns[1].function_call_output(call)["output"],
            format!("unsupported call: {name}")
        );
    }
    assert_eq!(
        turns[1].function_call_output("mixed")["output"],
        "Supply only the query string."
    );
    assert!(
        turns[1]
            .function_call_output("literal")
            .to_string()
            .contains("literal result")
    );
    Ok(())
}
