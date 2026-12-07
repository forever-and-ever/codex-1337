use crate::suite::code_mode::custom_tool_output_last_non_empty_text;
use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use codex_core::TurnInputRequest;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::user_input::UserInput;
use codex_utils_output_truncation::count_o200k_text;
use core_test_support::mock_server;
use core_test_support::nested_tools::fragments;
use core_test_support::responses;
use core_test_support::responses::ResponsesRequest;
use core_test_support::responses::strip_metadata_from_json;
use core_test_support::responses::strip_response_item_ids_from_json;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodexBuilder;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_mcp_server;
use core_test_support::wait_for_successful_turn;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use test_case::test_case;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::Request;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const SHOPPING_STATUS: &str = "shopping.hunt_status";
const SHOPPING_READ: &str = "shopping.hunt_read";
const PAPERS_SEARCH: &str = "papers.paper_search";
// This looks like the same prefix after Responses-name normalization.
const PUBLIC_ADVICE: &str = "shopping_advice";
const SKILL_TOOL_GATES: &str = r#"
[[tool_gates]]
server = "depot"
method_prefix = "shopping."
any_explicit_skill = ["shopping"]

[[tool_gates]]
server = "depot"
method_prefix = "papers."
any_explicit_skill = ["papers"]
"#;
const PROBE: &str = r#"
const probes = [];
for (const name of [
    "mcp__depot__shopping_hunt_status",
    "mcp__depot__papers_paper_search",
    "mcp__depot__shopping_advice",
]) {
    let described;
    try {
        describe_tool(name);
        described = true;
    } catch {
        described = false;
    }
    let receipt;
    try {
        receipt = (await tools[name]({})).content[0].text;
    } catch {
        receipt = "blocked";
    }
    probes.push({
        name,
        listed: ALL_TOOLS.some(tool => tool.name === name),
        searched: search_tools(name).matches.some(tool => tool.name === name),
        described,
        receipt,
    });
}
text(JSON.stringify(probes));
"#;

#[test_case(false; "responses")]
#[test_case(true; "responses_lite")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_skill_opens_only_its_mcp_family(use_responses_lite: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ungated_server = responses::start_mock_server().await;
    let gated_server = responses::start_mock_server().await;
    mock_server::run(&[&ungated_server, &gated_server], async {
        let gated = Box::pin(replay(&gated_server, use_responses_lite, /*gated*/ true)).await?;
        let ungated = Box::pin(replay(&ungated_server, use_responses_lite, /*gated*/ false)).await?;
        assert_eq!(gated.requests.len(), ungated.requests.len());
        let [
            sibling_start,
            before,
            before_result,
            shopping,
            shopping_result,
            sticky,
            sticky_result,
            sibling_after,
            sibling_result,
            papers,
            papers_result,
            resumed_request,
            resumed_result,
        ] = gated.requests.as_slice()
        else {
            bail!("expected thirteen model requests, got {}", gated.requests.len());
        };

        let initial = fragments(&before.input());
        let shopping_roster = fragments(&shopping.input());
        let papers_roster = fragments(&papers.input());
        assert_eq!(initial.len(), 1);
        assert_eq!(shopping_roster.len(), 2);
        assert_eq!(papers_roster.len(), 3);
        assert!(!initial[0].contains("shopping_hunt"));
        assert!(!initial[0].contains("papers_paper_search"));
        assert!(initial[0].contains("shopping_advice"));
        assert!(shopping_roster.starts_with(&initial));
        assert!(shopping_roster[1].contains("shopping_hunt_status"));
        assert!(shopping_roster[1].contains("shopping_hunt_read"));
        assert!(!shopping_roster[1].contains("papers_paper_search"));
        assert_eq!(fragments(&sticky.input()), shopping_roster);
        assert!(papers_roster.starts_with(&shopping_roster));
        assert!(papers_roster[2].contains("papers_paper_search"));
        assert!(!papers_roster[2].contains("shopping_hunt"));
        assert_eq!(fragments(&resumed_request.input()), papers_roster);
        for request in &gated.requests {
            let developer = request.message_input_texts("developer").concat();
            assert!(!developer.contains("Fixture shopping instructions."));
            assert!(!developer.contains("Fixture papers instructions."));
        }
        assert!(shopping.message_input_texts("user").iter().any(|message| {
            message.contains("<name>shopping</name>")
                && message.contains("Fixture shopping instructions.")
        }));
        assert!(papers.message_input_texts("user").iter().any(|message| {
            message.contains("<name>papers</name>")
                && message.contains("Fixture papers instructions.")
        }));

        assert!(sibling_after.input().starts_with(&sibling_start.input()));
        assert_eq!(fragments(&sibling_after.input()), initial);
        assert!(shopping.input().starts_with(&before_result.input()));
        assert!(sticky.input().starts_with(&shopping_result.input()));
        assert!(papers.input().starts_with(&sticky_result.input()));

        let tools = before.body_json()["tools"].clone();
        let catalog = before.inputs_of_type("additional_tools");
        assert!(tools.as_array().is_some_and(|tools| !tools.is_empty()) || !catalog.is_empty());
        let catalog_shape = strip_response_item_ids_from_json(Value::Array(catalog));
        for replay in [&gated, &ungated] {
            let sibling_catalog = replay.requests[0].inputs_of_type("additional_tools");
            let root_catalog = replay.requests[1].inputs_of_type("additional_tools");
            // Lite assigns the opening declaration a response-item ID per thread.
            // Preserve it within that thread, but compare schema rather than ID across threads.
            for (index, request) in replay.requests.iter().enumerate() {
                let original = if matches!(index, 0 | 7 | 8) {
                    &sibling_catalog
                } else {
                    &root_catalog
                };
                assert_eq!(request.body_json()["tools"], tools, "request {index}");
                assert_eq!(
                    &request.inputs_of_type("additional_tools"),
                    original,
                    "request {index}"
                );
            }
            for opening in [sibling_catalog, root_catalog] {
                assert_eq!(
                    strip_response_item_ids_from_json(Value::Array(opening)),
                    catalog_shape
                );
            }
        }

        for (request, call_id, open) in [
            (before_result, "before", &[PUBLIC_ADVICE][..]),
            (
                shopping_result,
                "shopping-grant",
                &[PUBLIC_ADVICE, SHOPPING_STATUS][..],
            ),
            (
                sticky_result,
                "sticky",
                &[PUBLIC_ADVICE, SHOPPING_STATUS][..],
            ),
            (sibling_result, "sibling-after", &[PUBLIC_ADVICE][..]),
            (
                papers_result,
                "papers-grant",
                &[PUBLIC_ADVICE, SHOPPING_STATUS, PAPERS_SEARCH][..],
            ),
            (
                resumed_result,
                "resumed",
                &[PUBLIC_ADVICE, SHOPPING_STATUS, PAPERS_SEARCH][..],
            ),
        ] {
            assert_probe(request, call_id, open)?;
        }

        for (request, call_id) in ungated.requests[2..].iter().step_by(2).zip([
            "before",
            "shopping-grant",
            "sticky",
            "sibling-after",
            "papers-grant",
            "resumed",
        ])
        {
            assert_probe(request, call_id, &[PUBLIC_ADVICE, SHOPPING_STATUS, PAPERS_SEARCH])?;
        }

        assert_eq!(
            gated.calls,
            [
                PUBLIC_ADVICE,
                SHOPPING_STATUS,
                PUBLIC_ADVICE,
                SHOPPING_STATUS,
                PUBLIC_ADVICE,
                PUBLIC_ADVICE,
                SHOPPING_STATUS,
                PAPERS_SEARCH,
                PUBLIC_ADVICE,
                SHOPPING_STATUS,
                PAPERS_SEARCH,
                PUBLIC_ADVICE,
            ],
            "closed nested or forged direct calls must never reach MCP"
        );

        let ungated_roster = fragments(&ungated.requests[1].input());
        assert_eq!(ungated_roster.len(), 1);
        let public_lines = ungated_roster[0]
            .lines()
            .filter(|line| !line.contains("shopping_hunt") && !line.contains("papers_paper_search"))
            .collect::<Vec<_>>();
        assert_eq!(public_lines, initial[0].lines().collect::<Vec<_>>());
        assert_eq!(ungated_roster[0].lines().count() - public_lines.len(), 3);
        let gated_initial = count_o200k_text(&initial[0]);
        let ungated_initial = count_o200k_text(&ungated_roster[0]);
        assert!(gated_initial < ungated_initial, "the uninvoked roster must get narrower");
        eprintln!(
            "mock paired replay (o200k compact JSON, Responses{}): model requests ungated={} gated={} extra=0; \
             logical widths ungated={:?} gated={:?}; total ungated={} gated={}; \
             first roster ungated={ungated_initial} gated={gated_initial}; \
             shopping amendment={} papers amendment={}",
            if use_responses_lite { " Lite" } else { "" },
            ungated.requests.len(),
            gated.requests.len(),
            ungated.widths,
            gated.widths,
            ungated.widths.iter().sum::<u64>(),
            gated.widths.iter().sum::<u64>(),
            count_o200k_text(&shopping_roster[1]),
            count_o200k_text(&papers_roster[2]),
        );
        Ok(())
    })
    .await
}

struct Replay {
    requests: Vec<ResponsesRequest>,
    calls: Vec<String>,
    widths: Vec<u64>,
}

async fn replay(server: &MockServer, use_responses_lite: bool, gated: bool) -> Result<Replay> {
    mount_depot(server).await;
    let mock = responses::mount_sse_sequence(
        server,
        vec![
            responses::sse_completed("sibling-start"),
            probe_response("before", /*forge_direct_call*/ true),
            responses::sse(vec![
                responses::ev_assistant_message("suggestion", "You could use $papers."),
                responses::ev_completed("before-done"),
            ]),
            probe_response("shopping-grant", /*forge_direct_call*/ false),
            responses::sse_completed("shopping-done"),
            probe_response("sticky", /*forge_direct_call*/ false),
            responses::sse_completed("sticky-done"),
            probe_response("sibling-after", /*forge_direct_call*/ false),
            responses::sse_completed("sibling-done"),
            probe_response("papers-grant", /*forge_direct_call*/ false),
            responses::sse_completed("papers-done"),
            probe_response("resumed", /*forge_direct_call*/ false),
            responses::sse_completed("resumed-done"),
        ],
    )
    .await;
    let test = builder(use_responses_lite)
        .with_home(fixture_home(server, gated)?)
        .build_with_auto_env(server)
        .await?;
    let sibling_options = test.start_thread_options().await;
    let sibling = Box::pin(test.thread_manager.start_thread(sibling_options))
        .await?
        .thread;
    wait_for_mcp_server(&test.codex, "depot").await?;
    wait_for_mcp_server(&sibling, "depot").await?;
    for (thread, prompt, direct_user) in [
        (&sibling, "Start a separate thread.", true),
        (&test.codex, "Use $papers.", false),
        (
            &test.codex,
            "Use $shopping. The literal `$papers` is only an example.",
            true,
        ),
        (&test.codex, "Continue.", true),
        (&sibling, "Continue here.", true),
        (&test.codex, "Use $papers.", true),
    ] {
        thread
            .start_or_steer_turn(
                TurnInputRequest::user_input(vec![UserInput::Text {
                    text: prompt.to_string(),
                    text_elements: Vec::new(),
                }])
                .from_direct_user(direct_user),
            )
            .await?;
        wait_for_successful_turn(thread).await;
    }

    let resumed = builder(use_responses_lite)
        .restart_with_auto_env(server, &test)
        .await?;
    wait_for_mcp_server(&resumed.codex, "depot").await?;
    resumed.submit_text_turn("Continue after restart.").await?;

    let requests = mock.requests();
    let paths = [
        (test.config.cwd.as_path(), "<INITIAL_CWD>"),
        (resumed.config.cwd.as_path(), "<RESUMED_CWD>"),
        (test.codex_home_path(), "<CODEX_HOME>"),
    ];
    let widths = requests
        .iter()
        .map(|request| logical_width(request, &paths))
        .collect();
    let calls = server
        .received_requests()
        .await
        .context("record mock MCP requests")?
        .into_iter()
        .filter(|request| request.url.path() == "/depot" && request.method.as_str() == "POST")
        .map(|request| request.body_json::<Value>())
        .collect::<Result<Vec<_>, _>>()?;
    let names = calls
        .iter()
        .filter(|request| request["method"] == "tools/call")
        .map(|request| {
            request["params"]["name"]
                .as_str()
                .map(str::to_owned)
                .context("raw MCP tool name")
        })
        .collect::<Result<Vec<_>>>()?;
    resumed.codex.shutdown_and_wait().await?;
    sibling.shutdown_and_wait().await?;
    Ok(Replay {
        requests,
        calls: names,
        widths,
    })
}

fn logical_width(request: &ResponsesRequest, paths: &[(&Path, &str)]) -> u64 {
    let mut body = request.body_json();
    // Measure retained input and declarations, not transport envelope IDs or options.
    let surface = json!({
        "input": strip_metadata_from_json(strip_response_item_ids_from_json(body["input"].take())),
        "tools": body["tools"].take(),
        "instructions": body["instructions"].take(),
    });
    let text = paths
        .iter()
        .fold(surface.to_string(), |text, (path, label)| {
            text.replace(path.to_string_lossy().as_ref(), label)
        });
    count_o200k_text(&text)
}

fn fixture_home(server: &MockServer, gated: bool) -> Result<Arc<TempDir>> {
    let home = Arc::new(TempDir::new()?);
    let gates = if gated { SKILL_TOOL_GATES } else { "" };
    let url = format!("{}/depot", server.uri());
    fs::write(
        home.path().join("config.toml"),
        format!(
            "{gates}\n[mcp_servers.depot]\nurl = {url:?}\nrequired = true\n\
             default_tools_approval_mode = \"approve\"\n\
             [features]\nincremental_tools = true\nincremental_exec_tools = true\n"
        ),
    )?;
    for name in ["shopping", "papers"] {
        let skill = home.path().join("skills").join(name);
        fs::create_dir_all(skill.join("agents"))?;
        fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: Fixture {name} instructions.\n---\n\
                 Fixture {name} instructions.\n"
            ),
        )?;
        fs::write(
            skill.join("agents/openai.yaml"),
            "policy:\n  allow_implicit_invocation: false\n",
        )?;
    }
    Ok(home)
}

fn builder(use_responses_lite: bool) -> TestCodexBuilder {
    test_codex()
        .with_config(|config| {
            super::super::configure_scenario_catalog(config);
            config.agents_enabled = false;
            config.include_skill_instructions = true;
            config.code_mode.disable_in_process_fallback = true;
        })
        .with_model_info_override("gpt-5.5", move |model| {
            model.use_responses_lite = use_responses_lite;
            model.tool_mode = Some(ToolMode::CodeModeOnly);
        })
}

fn assert_probe(request: &ResponsesRequest, call_id: &str, open: &[&str]) -> Result<()> {
    let text = custom_tool_output_last_non_empty_text(request, call_id)
        .with_context(|| format!("{call_id} did not produce exec text output"))?;
    let actual: Vec<Value> = serde_json::from_str(&text)
        .with_context(|| format!("{call_id} returned non-JSON output: {text:?}"))?;
    let expected = [SHOPPING_STATUS, PAPERS_SEARCH, PUBLIC_ADVICE].map(|name| {
        let open = open.contains(&name);
        json!({
            "name": format!("mcp__depot__{}", name.replace('.', "_")),
            "listed": open,
            "searched": open,
            "described": open,
            "receipt": if open { receipt(name) } else { "blocked".to_string() },
        })
    });
    assert_eq!(actual.as_slice(), expected.as_slice(), "{call_id}");
    Ok(())
}

fn probe_response(call_id: &str, forge_direct_call: bool) -> String {
    let mut events = vec![responses::ev_custom_tool_call(call_id, "exec", PROBE)];
    if forge_direct_call {
        events.push(responses::ev_function_call_with_namespace(
            "forged-direct",
            "mcp__depot",
            "shopping_hunt_status",
            "{}",
        ));
    }
    events.push(responses::ev_completed(call_id));
    responses::sse(events)
}

async fn mount_depot(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/depot"))
        .respond_with(|request: &Request| {
            let Ok(body) = request.body_json::<Value>() else {
                return ResponseTemplate::new(400);
            };
            let result = match body["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": body["params"]["protocolVersion"],
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fixture-depot", "version": "1"},
                }),
                Some("tools/list") => {
                    let tools = [
                        (SHOPPING_STATUS, "List shopping hunts."),
                        (SHOPPING_READ, "Read one collection from a shopping hunt."),
                        (PAPERS_SEARCH, "Find a paper by title, author, or keywords."),
                        (PUBLIC_ADVICE, "Read public consumer advice."),
                    ]
                    .map(|(name, description)| {
                        json!({
                            "name": name,
                            "description": description,
                            "inputSchema": {"type": "object", "additionalProperties": false},
                            "annotations": {"readOnlyHint": true},
                        })
                    });
                    json!({"tools": tools})
                }
                Some("tools/call") => {
                    let Some(name) = body["params"]["name"].as_str() else {
                        return ResponseTemplate::new(400);
                    };
                    json!({"content": [{"type": "text", "text": receipt(name)}]})
                }
                Some("notifications/initialized") => return ResponseTemplate::new(202),
                _ => return ResponseTemplate::new(405),
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": body["id"],
                "result": result,
            }))
        })
        .mount(server)
        .await;
}

fn receipt(name: &str) -> String {
    format!("fixture receipt for {name}")
}
