use super::*;

#[tokio::test]
async fn library_rebinds_source_to_each_cells_tools_without_capturing_locals() {
    let session = InProcessCodeModeSession::new();
    let delegate = Arc::new(ReleasableToolDelegate::default());
    let run = async |session: &InProcessCodeModeSession, source, enabled_tools| {
        session
            .execute(
                ExecuteRequest {
                    enabled_tools,
                    yield_time_ms: None,
                    ..execute_request(source)
                },
                delegate.clone(),
                /*preempt*/ None,
            )
            .await
            .unwrap()
            .initial_response()
            .await
            .unwrap()
    };
    let definition = run(
        &session,
        r#"
const inspect = async (request) => { await tools.echo(request); return request.message; };
const inspected = Function.prototype.toString.call(inspect);
Function.prototype.toString = () => "not actual source";
define("inspect", inspect);
store("inspect", "ordinary value");
define("compose", async (message) => (await use("inspect")({message})) + "!");
const closed = "not stored";
define("capture", () => closed);
if (source("inspect") !== inspected || load("inspect") !== "ordinary value") {
    throw new Error("source and stored values must be separate");
}
const mustReject = (run, fragment) => {
    try { run(); } catch (error) {
        if (String(error).includes(fragment)) return;
        throw error;
    }
    throw new Error("expected rejection: " + fragment);
};
mustReject(() => define("inspect", () => 0), "already exists");
mustReject(() => replace("missing", () => 0), "unknown");
mustReject(() => replace("inspect", inspect.bind(null)), "standalone");
mustReject(() => define("class", class { static {} }), "standalone");
mustReject(() => define("spaces forbidden", () => 0), "library name");
mustReject(() => define("huge", Function("//" + "x".repeat(17000))), "bytes");
if (source("inspect") !== inspected) throw new Error("a rejected edit changed the entry");
"#,
        vec![],
    )
    .await;
    assert!(
        matches!(
            definition,
            RuntimeResponse::Result {
                error_text: None,
                ..
            }
        ),
        "{definition:?}"
    );

    delegate.release_tool();
    let composed = run(
        &session,
        r#"
const names = library().map(({name, bytes}) => {
    if (bytes !== new TextEncoder().encode(source(name)).length) throw new Error(name);
    return name;
});
if (names.join() !== "capture,compose,inspect" || Object.hasOwn(globalThis, "inspect")) {
    throw new Error("incorrect catalog");
}
const closed = "not a binding either";
const tools = {};
try {
    use("capture")();
    throw new Error(closed);
} catch (error) {
    if (!(error instanceof ReferenceError)) throw error;
}
text(await use("compose")("composed"));
"#,
        vec![echo_tool()],
    )
    .await;
    assert!(
        matches!(&composed, RuntimeResponse::Result { error_text: None, content_items, .. }
        if content_items == &[FunctionCallOutputContentItem::InputText {
            text: "composed!".into(), max_tokens: None
        }]),
        "{composed:?}",
    );

    let unavailable = run(&session, r#"await use("compose")("must not run");"#, vec![]).await;
    assert!(
        matches!(&unavailable, RuntimeResponse::Result { error_text: Some(error), .. }
            if error.contains("tools.echo")),
        "{unavailable:?}"
    );

    let edits = run(
        &session,
        r#"
replace("inspect", async ({message}) => message.toUpperCase());
drop("capture");
try {
    source("capture");
    throw new Error("entry survived drop");
} catch (error) {
    if (!String(error).includes("unknown library entry")) throw error;
}
text(await use("compose")("edited"));
"#,
        vec![],
    )
    .await;
    assert!(
        matches!(&edits, RuntimeResponse::Result { error_text: None, content_items, .. }
        if content_items == &[FunctionCallOutputContentItem::InputText {
            text: "EDITED!".into(), max_tokens: None
        }]),
        "{edits:?}",
    );
    let isolated = run(
        &InProcessCodeModeSession::new(),
        r#"if (library().length !== 0) throw new Error("library leaked to another session");"#,
        vec![],
    )
    .await;
    assert!(
        matches!(
            isolated,
            RuntimeResponse::Result {
                error_text: None,
                ..
            }
        ),
        "{isolated:?}"
    );
}

#[tokio::test]
async fn library_completion_rejects_stale_edits_without_publishing_them() {
    let service = InProcessCodeModeSession::new();
    let delegate = Arc::new(ReleasableToolDelegate::default());
    let pending = service
        .execute_to_pending(
            ExecuteRequest {
                enabled_tools: vec![echo_tool()],
                ..execute_request(r#"define("stale", () => 1); await tools.echo({});"#)
            },
            delegate.clone(),
        )
        .await
        .unwrap();
    let ExecuteToPendingOutcome::Pending { cell_id, .. } = pending else {
        panic!("expected a pending library editor: {pending:?}");
    };

    let concurrent = execute(
        &service,
        ExecuteRequest {
            yield_time_ms: None,
            ..execute_request(
                r#"
if (library().length !== 0) throw new Error("uncommitted edits are visible");
define("winner", () => 2);
"#,
            )
        },
    )
    .await;
    assert!(
        matches!(
            concurrent,
            RuntimeResponse::Result {
                error_text: None,
                ..
            }
        ),
        "{concurrent:?}"
    );

    delegate.release_tool();
    let rejected = service
        .wait_to_pending(WaitToPendingRequest { cell_id })
        .await
        .unwrap();
    assert!(
        matches!(&rejected,
            WaitToPendingOutcome::LiveCell(ExecuteToPendingOutcome::Completed(
                RuntimeResponse::Result { error_text: Some(error), .. }
            )) if error.contains("Library changed in another cell")),
        "{rejected:?}"
    );

    let current = execute(
        &service,
        ExecuteRequest {
            yield_time_ms: None,
            ..execute_request(
                r#"
if (library().map(({name}) => name).join() !== "winner" || use("winner")() !== 2) {
    throw new Error("stale edits displaced a committed definition");
}
"#,
            )
        },
    )
    .await;
    assert!(
        matches!(
            current,
            RuntimeResponse::Result {
                error_text: None,
                ..
            }
        ),
        "{current:?}"
    );
}
