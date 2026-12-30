use std::fs;

use anyhow::Result;
use codex_host_access::Suggestion;
use crossterm::event::KeyCode;
use tokio::sync::mpsc::unbounded_channel;

use super::AppEventSender;
use super::BottomPaneView;
use super::Buffer;
use super::Editor;
use super::Rect;
use super::Renderable;
use crate::keymap::RuntimeKeymap;

#[tokio::test]
async fn only_the_review_screen_commits_the_selected_paths() -> Result<()> {
    use KeyCode::Down;
    use KeyCode::Enter;
    use KeyCode::Esc;

    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    let file = dir.path().join("sample.txt");
    fs::write(&file, "sample")?;
    let thread = "816d22c5-0c01-4cff-bbc5-b41486ca5342";
    codex_host_access::attach(&profile, thread, None, false)?;
    let family = codex_host_access::family(thread)?;
    let pending = family.request(vec![Suggestion {
        alias: "sample".into(),
        path: Some(file.display().to_string()),
        read_only: true,
        reason: "read service configuration".into(),
    }])?;
    let (tx, _rx) = unbounded_channel();
    let open = || {
        Editor::new(
            family,
            AppEventSender::new(tx.clone()),
            RuntimeKeymap::default_list(),
        )
    };
    let press = |view: &mut Editor, keys: &[KeyCode]| {
        let area = Rect::new(0, 0, 96, 22);
        for key in keys {
            view.render(area, &mut Buffer::empty(area));
            view.handle_key_event((*key).into());
        }
    };
    let mut view = open()?;
    press(&mut view, &[Esc]);
    assert!(view.is_complete());
    assert!(family.waiting());
    let mut view = open()?;
    press(&mut view, &[Enter, Down, Down, Down, Down, Enter]);
    assert_eq!(
        view.draft.as_ref().map(|draft| draft.grants().len()),
        Some(1)
    );
    press(&mut view, &[Down, Down, Down, Enter]);
    assert_eq!(family.count(), Some(0));
    press(&mut view, &[Down, Down, Enter]);
    assert!(view.is_complete());
    let handles = pending.answer().await?;
    assert_eq!(handles.len(), 1);
    assert_eq!(handles[0].path, "/files/sample");
    assert!(!handles[0].write);
    let mut view = open()?;
    press(
        &mut view,
        &[Down, Enter, Down, Down, Down, Down, Down, Enter],
    );
    assert_eq!(family.count(), Some(1));
    press(&mut view, &[Down, Down, Enter, Down, Down, Enter]);
    assert_eq!(family.count(), Some(0));
    Ok(())
}
