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
use crate::chatwidget::tests::make_chatwidget_manual_with_sender;
use crate::render::renderable::Renderable;

struct Screen {
    chat: ChatWidget,
    area: Rect,
}

impl Screen {
    fn render(&mut self) -> String {
        self.chat.bottom_pane.pre_draw_tick();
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
        self.chat.show_file_access(family);
        self.wait(if family.waiting() {
            "New Files Request"
        } else {
            "File Access"
        })
        .await
    }
}

fn row(alias: &str, path: Option<&Path>, read_only: bool) -> Suggestion {
    Suggestion {
        alias: alias.into(),
        path: path.map(|p| p.display().to_string()),
        read_only,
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
        area: Rect::new(0, 0, 98, 26),
    };

    let pending = family.request(vec![row("doc", Some(&docs), true)])?;
    ui.open(family).await;
    ui.click("Approve 1");
    ui.wait("").await;
    let doc = json!({"path":"/files/doc", "tree":false, "write":false});
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({"decision":"approved","granted":[doc]})
    );

    let pending = family.request(vec![row("src", Some(&src), false)])?;
    ui.open(family).await;
    ui.key(Char('a'));
    ui.wait("").await;
    let project = json!({"path":"/files/src", "tree":true, "write":true});
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({"decision":"approved","granted":[project]})
    );

    let pending = family.request(vec![
        row("src", Some(&src), false),
        row("doc", Some(&docs), true),
        row("config", Some(&config), true),
    ])?;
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
            "granted":[{"path":"/files/doc","tree":false,"write":true},
                       {"path":"/files/config","tree":false,"write":false}]
        })
    );
    assert_eq!(family.handles()?.len(), 3);

    let pending = family.request(vec![row("doc", Some(&docs), false)])?;
    ui.open(family).await;
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","granted":[{"path":"/files/doc","tree":false,"write":true}]
        })
    );
    let pending = family.request(vec![row("other", None, true)])?;
    let choose = ui.open(family).await;
    assert!(choose.contains("Choose file or folder") && choose.contains("Enter Choose"));
    ui.key(Char('a'));
    assert!(family.waiting());
    ui.key(Esc);
    assert!(family.waiting());
    ui.open(family).await;
    ui.key(Delete);
    assert!(!ui.render().contains("Approve 0"));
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
    let pending = family.request(vec![row("actual", None, true)])?;
    ui.open(family).await;
    ui.click("Choose file");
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
    assert!(retry.contains("Check first.") && family.waiting());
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
            "granted":[{"path":"/files/actual","tree":false,"write":false}]
        })
    );

    let long = dir
        .path()
        .join("a-long-path-to-the-distinguishing-file-for-review.txt");
    fs::write(&long, "long")?;
    let many = (0..16)
        .map(|n| {
            row(
                &format!("pick{n}"),
                (n == 15).then_some(long.as_path()),
                true,
            )
        })
        .collect();
    let pending = family.request(vec![row("changed", Some(&config), false)])?;
    ui.open(family).await;
    assert!(ui.render().contains("Already shared"));
    ui.key(Enter);
    ui.chat.handle_paste(long.display().to_string());
    ui.key(Enter);
    ui.wait("Approve 1").await;
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({
            "decision":"approved","substituted":["/files/changed"],
            "granted":[{"path":"/files/changed","tree":false,"write":true}]
        })
    );
    let pending = family.request(many)?;
    ui.area = Rect::new(0, 0, 44, 15);
    ui.open(family).await;
    ui.pointer("Choose", MouseEventKind::ScrollDown);
    assert!(ui.render().contains("2/16"));
    ui.key(End);
    let last = ui.render();
    assert!(
        last.contains("16/16") && last.contains("review.txt") && last.contains("Deny"),
        "{last}"
    );
    ui.key(Char('?'));
    ui.wait("/files/pick15").await;
    ui.key(Esc);
    ui.key(Char('d'));
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        json!({"decision":"denied","granted":[]})
    );

    ui.area = Rect::new(0, 0, 98, 26);
    ui.open(family).await;
    ui.key(Char('+'));
    ui.chat.handle_paste("picked".into());
    ui.key(Enter);
    ui.chat.handle_paste(dir.path().display().to_string());
    fs::write(dir.path().join("second.txt"), "second")?;
    ui.key(Tab);
    ui.wait("Choose this folder").await;
    for c in "sec".chars() {
        ui.key(Char(c));
    }
    assert!(!ui.render().contains("actual.txt"));
    ui.key(Enter);
    ui.wait("/files/picked").await;
    ui.key(Char('a'));
    ui.wait("").await;
    assert!(
        family
            .handles()?
            .iter()
            .any(|h| h.path == "/files/picked" && h.write)
    );
    ui.open(family).await;
    for _ in 0..6 {
        ui.key(Delete);
    }
    ui.key(Char('a'));
    ui.wait("").await;
    assert_eq!(family.handles()?, [] as [codex_host_access::Handle; 0]);
    Ok(())
}
