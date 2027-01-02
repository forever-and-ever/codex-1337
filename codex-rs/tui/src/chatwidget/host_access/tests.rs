//! Exercise the real modal stack, including mouse coordinates and the Host
//! builder. A visible list, a decision and the resulting family must agree.
use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use codex_host_access::Family;
use codex_host_access::Suggestion;
use crossterm::event::KeyCode;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::json;

use super::ChatWidget;
use super::Editor;
use super::Page;
use super::review::Review;
use crate::bottom_pane::BottomPaneView;
use crate::chatwidget::tests::make_chatwidget_manual_with_sender;
use crate::chatwidget::tests::render_bottom_popup;
use crate::render::renderable::Renderable;
use crate::terminal_program_status::ProgramStatusKind;
use crate::tui::FrameRequester;

struct Screen {
    chat: ChatWidget,
    family: Family,
    area: Rect,
}

impl Screen {
    fn render(&mut self) -> String {
        self.chat.bottom_pane.pre_draw_tick();
        self.chat.sync_file_access(Some(self.family));
        let Some(dialog) = self.chat.bottom_pane.centered_dialog() else {
            return String::new();
        };
        let mut buf = Buffer::empty(self.area);
        dialog.render(self.area, &mut buf);
        (0..self.area.height)
            .map(|y| {
                (0..self.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn wait(&mut self, until: &str) -> String {
        let mut frame = String::new();
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                frame = self.render();
                if (until.is_empty() && frame.is_empty())
                    || (!until.is_empty() && frame.contains(until))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(result.is_ok(), "waiting for {until:?}\n{frame}");
        frame
    }

    fn key(&mut self, key: KeyCode) {
        self.chat.handle_key_event(key.into());
        self.render();
    }

    fn pointer(&mut self, text: &str, kind: MouseEventKind) {
        let screen = self.render();
        let (row, column) = screen
            .lines()
            .enumerate()
            .find_map(|(i, line)| {
                let (left, _) = line.split_once(text)?;
                Some((
                    u16::try_from(i).ok()?,
                    u16::try_from(left.chars().count()).ok()?,
                ))
            })
            .unwrap_or_else(|| panic!("missing {text:?}\n{screen}"));
        assert!(self.chat.handle_file_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE
        }));
        self.render();
    }

    fn click(&mut self, text: &str) {
        self.pointer(text, MouseEventKind::Down(MouseButton::Left));
    }

    async fn open(&mut self, family: Family) -> String {
        self.chat.show_file_access(family, family.pending_request());
        self.wait(if family.pending_request().is_some() {
            "New Files Request"
        } else {
            "File Access"
        })
        .await
    }
}

fn mirror(path: &Path) -> String {
    format!("/files{}", path.display())
}

fn row(path: &Path, read_only: bool) -> Suggestion {
    Suggestion {
        path: path.display().to_string(),
        access: if read_only {
            codex_host_access::Access::Read
        } else {
            codex_host_access::Access::Edit
        },
        admin: false,
        reason: "Edit and test the approval screen.".into(),
    }
}

#[tokio::test]
async fn host_files_decide_only_the_displayed_selection() -> Result<()> {
    use KeyCode::*;

    let home = tempfile::tempdir()?;
    let dir = tempfile::Builder::new()
        .prefix("demo-")
        .tempdir_in("/tmp")?;
    let src = dir.path().join("host-access");
    let docs = dir.path().join("fork.md");
    let config = dir.path().join("lands.md");
    fs::create_dir(&src)?;
    fs::write(&docs, "first")?;
    fs::write(&config, "other")?;
    let thread = "816d22c5-0c01-4cff-bbc5-b41486ca5342";
    codex_host_access::attach(home.path(), thread, None, false)?;
    let family = codex_host_access::family(thread)?;
    let (chat, _tx, _rx, _commands) = make_chatwidget_manual_with_sender().await;
    let mut ui = Screen {
        chat,
        family,
        area: Rect::new(0, 0, 98, 26),
    };

    let absent = dir.path().join("absent.txt");
    let pending = family.request(vec![row(&absent, true), row(&docs, true)])?;
    // A notice during typing used to be lost permanently. No second
    // broadcast is needed when the composer becomes available.
    ui.chat.bottom_pane.insert_str("draft");
    assert_eq!(ui.render(), "");
    assert_eq!(ui.chat.bottom_pane.composer_text(), "draft");
    assert_eq!(
        ui.chat.bottom_pane.program_status_blocked_kind(),
        Some(ProgramStatusKind::Permission)
    );
    let waiting = render_bottom_popup(&ui.chat, 98);
    assert!(
        waiting.contains("Waiting for file access · /access"),
        "{waiting}"
    );
    ui.chat.bottom_pane.clear_composer_for_ctrl_c();
    let guesses = ui.wait("New Files Request").await;
    assert!(guesses.contains("Approve 1 + send 1 error"), "{guesses}");
    ui.click("Approve 1");
    ui.wait("").await;
    let doc = json!({"path":mirror(&docs), "tree":false, "write":false});
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","granted":[doc],
            "errors":[{"path":absent,"error":"Not found."}]
        })
    );

    // A new request can be queued before a cancelled modal is popped.
    let cancelled = family.request(vec![row(&docs, false)])?;
    ui.wait("New Files Request").await;
    drop(cancelled);
    let pending = family.request(vec![row(&src, false)])?;
    let second = ui.wait("host-access/").await;
    assert!(second.contains("[rw]"), "{second}");
    ui.key(Char('a'));
    ui.wait("").await;
    let project = json!({"path":mirror(&src), "tree":true, "write":true});
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({"decision":"approved","granted":[project]})
    );

    let pending = family.request(vec![row(&src, false), row(&docs, true), row(&config, true)])?;
    let first = ui.open(family).await;
    assert!(first.contains("host-access/") && first.contains("Approve 3"));
    ui.click("[rw]");
    ui.key(Down);
    ui.key(Char(' '));
    ui.key(Down);
    ui.key(Delete);
    assert!(ui.render().contains("Approve 2"));
    ui.key(Char('u'));
    ui.click("×");
    ui.key(Home);
    ui.key(Char('f'));
    for c in "Read and adjust.".chars() {
        ui.key(Char(c));
    }
    ui.key(Enter);
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved", "note":"Read and adjust.",
            "granted":[{"path":mirror(&docs),"tree":false,"write":true},
                       {"path":mirror(&config),"tree":false,"write":false}]
        })
    );
    assert_eq!(family.handles()?.len(), 3);

    // Old file grant, replaced folder, two missing sidecars and an unrelated
    // grant: one key still answers the entire request.
    let saved = dir.path().join("save");
    fs::write(&saved, "second")?;
    fs::rename(&saved, &docs)?;
    fs::rename(&src, dir.path().join("previous"))?;
    fs::create_dir(&src)?;
    let sidecar = dir.path().join("absent-shm");
    let pending = family.request(vec![
        row(&docs, false),
        row(&absent, true),
        row(&sidecar, true),
        row(&config, true),
    ])?;
    let mixed = ui.open(family).await;
    assert!(mixed.contains("Approve 2 + send 2 errors"), "{mixed}");
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved",
            "granted":[{"path":mirror(&docs),"tree":false,"write":true},
                       {"path":mirror(&config),"tree":false,"write":false}],
            "errors":[{"path":absent,"error":"Not found."},
                      {"path":sidecar,"error":"Not found."}]
        })
    );
    ui.open(family).await;
    ui.key(Down);
    let unavailable = ui.render();
    assert!(
        unavailable.contains("Folder replaced.") && unavailable.contains("Enter reselects"),
        "{unavailable}"
    );
    ui.key(Esc);
    let pending = family.request(vec![row(&src, false)])?;
    let refresh = ui.open(family).await;
    assert!(
        refresh.contains("Folder replaced.") && refresh.contains("Approve 1"),
        "{refresh}"
    );
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?["granted"],
        json!([project])
    );
    assert!(!serde_json::to_string(&family.handles()?)?.contains("unavailable"));
    let pending = family.request(vec![row(&absent, true)])?;
    let choose = ui.open(family).await;
    assert!(
        choose.contains("absent.txt")
            && choose.contains("Not found")
            && choose.contains("Send errors"),
        "{choose}"
    );
    // An absent guess must not become a grant if the file appears before approval.
    fs::write(&absent, "late")?;
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","granted":[],
            "errors":[{"path":absent,"error":"Not found."}]
        })
    );
    assert_eq!(family.handles()?.len(), 3);
    fs::remove_file(&absent)?;

    let pending = family.request(vec![row(&absent, true)])?;
    ui.open(family).await;
    ui.key(Esc);
    assert!(family.pending_request().is_some());
    assert_eq!(ui.render(), "");
    assert!(render_bottom_popup(&ui.chat, 98).contains("Waiting for file access"));
    ui.open(family).await;
    ui.key(Delete);
    assert!(!ui.render().contains("Send errors"));
    ui.key(Char('a'));
    ui.key(Char('u'));
    ui.key(Char('f'));
    ui.chat
        .bottom_pane
        .handle_paste("Use a different checkout.".into());
    ui.key(Esc);
    ui.click("Deny");
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"denied","note":"Use a different checkout.","granted":[]
        })
    );
    assert_eq!(family.handles()?.len(), 3);

    let path = dir.path().join("actual.txt");
    fs::write(&path, "stable")?;
    let pending = family.request(vec![row(&absent, true)])?;
    ui.open(family).await;
    ui.click("absent.txt");
    ui.chat.bottom_pane.handle_paste(path.display().to_string());
    ui.key(Enter);
    ui.wait("Approve 1").await;
    fs::rename(&path, dir.path().join("old"))?;
    fs::write(&path, "replacement")?;
    ui.key(Char('f'));
    ui.chat.bottom_pane.handle_paste("Check first.".into());
    ui.key(Enter);
    ui.key(Char('a'));
    let retry = ui.wait("changed").await;
    assert!(retry.contains("Check first.") && family.pending_request().is_some());
    assert_eq!(family.handles()?.len(), 3);
    ui.key(Enter);
    ui.key(Enter);
    ui.wait("Approve 1").await;
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","note":"Check first.",
            "substituted":[{"requested":absent,"granted":mirror(&path)}],
            "granted":[{"path":mirror(&path),"tree":false,"write":false}]
        })
    );

    let long = dir
        .path()
        .join("a-long-path-to-the-distinguishing-file-for-review.txt");
    fs::write(&long, "long")?;
    let many = (0..16)
        .map(|n| {
            if n == 15 {
                row(&long, true)
            } else {
                row(&dir.path().join(format!("entry-{n}")), true)
            }
        })
        .collect();
    let pending = family.request(vec![row(&config, false)])?;
    ui.open(family).await;
    assert!(ui.render().contains("Currently [r]"));
    ui.key(Enter);
    ui.chat.handle_paste(long.display().to_string());
    ui.key(Enter);
    ui.wait("Approve 1").await;
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","substituted":[{"requested":config,"granted":mirror(&long)}],
            "granted":[{"path":mirror(&long),"tree":false,"write":true}]
        })
    );
    let pending = family.request(many)?;
    ui.area = Rect::new(0, 0, 44, 15);
    let list = ui.open(family).await;
    assert!(
        list.contains("Approve 1 + 15 errors") && list.contains("Deny") && list.contains('?'),
        "{list}"
    );
    ui.pointer("entry-0", MouseEventKind::ScrollDown);
    assert!(ui.render().contains("2/16"));
    ui.key(End);
    let last = ui.render();
    assert!(
        last.contains("16/16") && last.contains("review.txt") && last.contains("Deny"),
        "{last}"
    );
    ui.key(Char('?'));
    ui.wait("File Access").await;
    ui.key(Esc);
    ui.key(Char('d'));
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({"decision":"denied","granted":[]})
    );

    ui.area = Rect::new(0, 0, 98, 26);
    ui.open(family).await;
    ui.key(Char('+'));
    let manual = ui.render();
    assert!(manual.contains("Desktop path"));
    ui.chat.handle_paste(dir.path().display().to_string());
    fs::write(dir.path().join("second.txt"), "second")?;
    fs::create_dir_all(dir.path().join("branch/twig"))?;
    fs::write(dir.path().join("branch/twig/leaf.txt"), "leaf")?;
    ui.key(Tab);
    ui.wait("Choose this folder").await;
    for c in "branch".chars() {
        ui.key(Char(c));
    }
    ui.key(Right);
    ui.wait("▷ twig/").await;
    ui.click("▷ twig/");
    ui.wait("leaf.txt").await;
    ui.key(Left);
    assert!(!ui.render().contains("leaf.txt"));
    ui.key(Left);
    ui.key(Left);
    assert!(!ui.render().contains("twig/"));
    for c in "sec".chars() {
        ui.key(Char(c));
    }
    assert!(!ui.render().contains("actual.txt"));
    ui.key(Enter);
    let picked = ui.wait("A Apply").await;
    assert!(picked.contains("second.txt"));
    ui.key(Char('a'));
    ui.wait("").await;
    assert!(
        family
            .handles()?
            .iter()
            .any(|h| h.path == mirror(&dir.path().join("second.txt")) && h.write)
    );
    ui.open(family).await;
    for _ in 0..6 {
        ui.key(Delete);
    }
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(family.handles()?, [] as [codex_host_access::Handle; 0]);

    let request = family.request(vec![row(dir.path(), true)])?;
    ui.wait("New Files Request").await;
    ui.key(Char('l'));
    let list = ui.render();
    assert!(
        list.contains("[ls]") && list.contains("Names and types only"),
        "{list}"
    );
    ui.key(Char('a'));
    ui.wait("").await;
    let listing = serde_json::to_value(request.answer().await?)?;
    let entries = listing["granted"][0]["entries"]
        .as_array()
        .expect("listing");
    assert!(
        entries
            .iter()
            .any(|e| e["name"] == "second.txt" && e["kind"] == "file")
    );

    // The editor is linked to the production controller. Only inspect and
    // decline privileged requests here; authentication belongs to Host.
    let request = family.request(vec![row(&absent, false), row(&docs, true)])?;
    ui.wait("New Files Request").await;
    ui.key(Char('n'));
    ui.key(Down);
    ui.key(Char('r'));
    let root = ui.render();
    assert!(
        root.contains("[new] root") && root.contains("[r]") && root.contains("Approve 2"),
        "{root}"
    );
    ui.key(Char('d'));
    ui.wait("").await;
    assert!(matches!(
        request.answer().await?,
        codex_host_access::Decision::Denied { .. }
    ));
    assert!(!absent.exists());

    // Render the same combined review used by the controller, including a
    // missing final newline, a terminal control, and a new file with no body.
    let mut dialog = Editor::new(
        family,
        None,
        super::FilePointer::default(),
        FrameRequester::test_dummy(),
    );
    dialog.finish(Ok(super::Update::Open(family.review()?, None)));
    dialog.page = Page::Review(Review::from_changes(
        [
            ("/example/settings", "x=1\n", "x=2\x1b \r\nmore", None),
            (
                "/example/new",
                "",
                "",
                Some(codex_host_access::CreationMode::Private),
            ),
        ]
        .into_iter(),
    ));
    let draw = |width, height| {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        dialog.render(area, &mut buf);
        (0..height)
            .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let frame = draw(62, 18);
    for needle in [
        "Review root changes",
        "/example/settings",
        "-x=1",
        r"+x=2\u{1b} \r",
        "No newline",
        "/example/new",
        "M root:root 0600",
        "A Install all 2",
    ] {
        assert!(frame.contains(needle), "missing {needle}\n{frame}");
    }
    dialog.handle_key_event(Char('m').into());
    // The edited state must have been drawn before the install key works.
    dialog.handle_key_event(Char('a').into());
    assert!(dialog.pending.is_none());
    let Page::Review(review) = &dialog.page else {
        anyhow::bail!("Missing review")
    };
    assert_eq!(
        review.files[1].mode,
        Some(codex_host_access::CreationMode::Readable)
    );
    dialog.handle_key_event(Tab.into());
    let Page::Review(review) = &dialog.page else {
        anyhow::bail!("Missing review")
    };
    assert!(review.offset > 0);
    dialog.handle_key_event(Esc.into());
    assert!(matches!(dialog.page, Page::List));
    Ok(())
}
