use super::*;
use crate::keymap::RuntimeKeymap;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::ThreadStartParams;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::mpsc::unbounded_channel;

fn press(view: &mut Lands<'_>, keys: &[KeyCode]) {
    let area = Rect::new(0, 0, 72, 16);
    for &key in keys {
        view.render(area, &mut Buffer::empty(area));
        view.handle_key_event(key.into());
    }
}

#[tokio::test]
async fn desktop_edits_are_bound_to_one_installation_and_one_snapshot() -> io::Result<()> {
    use KeyCode::Down;
    use KeyCode::Enter;
    use KeyCode::Esc;

    let root = tempfile::tempdir()?;
    let store = access::Store {
        ceilings: &root.path().join("ceilings"),
        choices: &root.path().join("choices"),
    };
    let endpoint = root.path().join("create");
    let listener = UnixListener::bind(&endpoint)?;
    let (frames, mut redraw) = FrameRequester::test_channel();
    let id = "eeeeeeeeeeeeeeeeeeeeeeee";
    let file = format!("{id}.json");
    fs::create_dir_all(store.ceilings.join("skills/cad"))?;
    fs::write(store.ceilings.join("skills/cad/SKILL.md"), "CAD")?;
    fs::create_dir(store.choices)?;
    fs::write(
        store.ceilings.join(&file),
        json!({
            "id":id, "label":"Demo", "providers":{"chatgpt":true,"claude":false,"openrouter":true},
            "tools":"full-access", "depot":["notes"]
        })
        .to_string(),
    )?;
    let settings = store.choices.join("lands.toml");
    let initial = format!(
        r#"[Demo]
id = "{id}"
tools = "full-access" # new chats
providers = {{ chatgpt = true, claude = false, openrouter = true }}
depot = ["notes"]
skills = []
"#
    );
    fs::write(&settings, &initial)?;
    let read = || LandAccess::read(store.ceilings, store.choices, id);
    let old = read()?;
    let (tx, rx) = unbounded_channel();
    let mut view = Lands::new(
        Catalog {
            lands: vec![Land {
                label: "Demo",
                local_id: Some(id),
            }],
            store,
            endpoint: &endpoint,
            frames,
        },
        AppEventSender::new(tx),
        RuntimeKeymap::default_list(),
    );
    let mut params = ThreadStartParams {
        ambient_permissions: true,
        ..Default::default()
    };
    store.apply(id, &mut params)?;
    assert_eq!(params.permissions.as_deref(), Some(":danger-full-access"));
    assert_eq!(params.approval_policy, Some(AskForApproval::Never));

    press(&mut view, &[Enter, Enter, Esc]);
    assert_eq!(read()?, old);
    fs::write(
        &settings,
        format!("{initial}\n[Elsewhere]\n# edited by hand\n"),
    )?;
    // The blocked provider is visible but cannot be selected.
    press(
        &mut view,
        &[
            Enter, Enter, Down, Down, Enter, Down, Enter, Down, Enter, Down, Enter,
        ],
    );
    let saved = read()?;
    assert_eq!(saved.choice.skills, saved.ceiling.skills);
    let contents = fs::read_to_string(&settings)?;
    assert!(contents.contains("# new chats"));
    assert!(contents.contains("[Elsewhere]"));
    assert_eq!(
        saved.providers(&Scope {
            chatgpt: true,
            claude: true,
            openrouter: false
        }),
        Scope::default()
    );
    assert!(saved.choice.providers.openrouter);
    assert!(saved.choice.depot.is_empty());
    assert!(!saved.choice.providers.claude);
    assert!(store.save(&old, &old.choice).is_err());
    assert_eq!(read()?, saved);
    params.ambient_permissions = false;
    store.apply(id, &mut params)?;
    assert_eq!(params.permissions.as_deref(), Some(":danger-full-access"));
    params.ambient_permissions = true;
    store.apply(id, &mut params)?;
    assert_eq!(params.permissions.as_deref(), Some(":land-review"));
    assert_eq!(params.approval_policy, Some(AskForApproval::OnRequest));
    assert_eq!(
        params.approvals_reviewer,
        Some(codex_app_server_protocol::ApprovalsReviewer::User)
    );
    let mut auto = saved.choice.clone();
    auto.tools = Tools::Guardian;
    store.save(&saved, &auto)?;
    store.apply(id, &mut params)?;
    assert_eq!(params.permissions.as_deref(), Some(":land-review"));
    assert_eq!(
        params.approvals_reviewer,
        Some(codex_app_server_protocol::ApprovalsReviewer::AutoReview)
    );
    store.save(&read()?, &saved.choice)?;

    for name in ["jira_at_home", "mail"] {
        fs::create_dir_all(store.ceilings.join("depot").join(name))?;
    }
    press(&mut view, &[Down, Enter]);
    assert!(view.handle_paste("CAD".into()));
    press(
        &mut view,
        &[
            Enter, Enter, Down, Down, Down, Enter, Down, Down, Down, Enter,
        ],
    );
    let (mut peer, _) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept()).await??;
    let mut body = Vec::new();
    peer.read_to_end(&mut body).await?;
    let message: serde_json::Value = serde_json::from_slice(&body)?;
    let request = serde_json::to_vec(&message["create"])?;
    assert!(matches!(view.page, Page::Waiting { .. }));
    peer.write_all(br#"{"status":"ready","id":"aaaaaaaaaaaaaaaaaaaaaaaa"}"#)
        .await?;
    peer.shutdown().await?;
    tokio::time::timeout(std::time::Duration::from_secs(2), redraw.recv()).await?;
    assert!(view.pre_draw_tick(Instant::now()));
    assert!(matches!(view.page, Page::Ready { ref name, .. } if name == "CAD"));
    let roster = json!([{"label":"Demo","id":id,"address":"local","directory":"/work"}]);
    press(&mut view, &[Enter]);
    let (mut opener, _) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept()).await??;
    let mut open = Vec::new();
    opener.read_to_end(&mut open).await?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&open)?,
        json!({"open":{"id":"aaaaaaaaaaaaaaaaaaaaaaaa", "name":"CAD"}})
    );
    opener.write_all(br#"{"status":"opened"}"#).await?;
    opener.shutdown().await?;
    tokio::time::timeout(std::time::Duration::from_secs(2), redraw.recv()).await?;
    assert!(view.pre_draw_tick(Instant::now()));
    assert!(matches!(view.page, Page::Roster));
    let plan = provision::land_plan(&serde_json::to_vec(&roster)?, &request)?;
    assert_eq!(plan["git"]["mode"], "developer");
    assert_eq!(plan["initial_access"]["depot"], json!(["jira_at_home"]));
    assert_eq!(
        plan["initial_access"]["providers"],
        json!({"chatgpt":true,"claude":false,"openrouter":false})
    );
    assert_eq!(plan["append_after_checks"]["label"], "CAD");
    assert_eq!(read()?, saved);
    assert!(rx.is_empty());

    // A tighter ceiling must constrain a saved choice without a second save.
    let mut ceiling = saved.ceiling;
    ceiling.providers.openrouter = false;
    ceiling.tools = Tools::Workspace;
    let mut enrolled = serde_json::to_value(&ceiling)?;
    enrolled["label"] = json!("Demo");
    fs::write(store.ceilings.join(&file), serde_json::to_vec(&enrolled)?)?;
    fs::write(&settings, initial)?;
    store.apply(id, &mut params)?;
    assert_eq!(params.permissions.as_deref(), Some(":workspace"));
    assert_eq!(read()?.providers(&old.choice.providers), ceiling.providers);
    assert!(store.save(&old, &old.choice).is_err());
    Ok(())
}
