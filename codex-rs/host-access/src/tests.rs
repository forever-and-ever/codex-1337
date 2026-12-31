use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use anyhow::Result;
use tempfile::tempdir;
use uuid::Uuid;

use super::Desk;
use super::Family;
use super::Suggestion;

fn attached(desk: &'static Desk, thread: Uuid) -> Family {
    let id = desk.counts()[&thread].0;
    Family { desk, thread, id }
}

#[tokio::test]
async fn only_a_live_family_decision_releases_a_command() -> Result<()> {
    let fixture = tempdir()?;
    let home = fixture.path().canonicalize()?;
    let profile = home.join("private");
    let desk = Box::leak(Box::new(Desk::new(&profile)));
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    let other = Uuid::new_v4();
    assert!(desk.join(other, None, true).is_err());
    assert!(desk.join(child, Some(root), false).is_err());
    desk.join(root, None, false)?;
    desk.join(child, Some(root), false)?;
    desk.join(other, None, false)?;
    let parent = attached(desk, root);
    let branch = attached(desk, child);
    let sibling = attached(desk, other);
    let tree = home.join("tree");
    fs::create_dir(&tree)?;
    fs::write(tree.join("read"), "hello")?;
    let private = home.join("sibling");
    fs::write(&private, "private")?;
    let ask = || {
        branch.request(vec![Suggestion {
            alias: "project".into(),
            reason: "inspect build".into(),
            path: None,
            read_only: false,
        }])
    };
    let indirect = home.join("indirect");
    symlink(&tree, &indirect)?;
    symlink("read", tree.join("inside"))?;
    symlink(&private, tree.join("outside"))?;
    let mut setup = parent.review()?;
    assert!(setup.select("secrets", &profile, true).is_err());
    assert!(setup.select("link", &indirect, true).is_err());
    assert!(setup.select("link", &indirect.join("read"), true).is_err());
    setup.select("file", &private, false)?;
    setup.apply("")?;
    let stale = parent.review()?;
    let pending = ask()?;
    let mut review = parent.review()?;
    assert!(review.apply("").is_err());
    review.select("project", &tree, true)?;
    review.apply("Only the project.")?;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        serde_json::json!({
            "decision":"approved", "note":"Only the project.",
            "granted":[{"path":"/files/project", "tree":true, "write":true}]
        })
    );
    assert_eq!(branch.handles()?.len(), 2);
    assert!(stale.apply("").is_err());
    assert_eq!(sibling.handles()?, [] as [super::Handle; 0]);
    let canceled = ask()?;
    let mut old = parent.review()?;
    old.select("project", &tree, false)?;
    drop(canceled);
    assert!(old.apply("").is_err());

    let covered = branch.request(vec![Suggestion {
        alias: "part".into(),
        reason: "Review just this file".into(),
        path: Some(tree.join("read").display().to_string()),
        read_only: true,
    }])?;
    let mut draft = parent.review()?;
    assert!(draft.apply("").is_err());
    draft.remove(0);
    assert_eq!(draft.retained(), Some("project"));
    assert!(draft.apply("").is_err());
    draft.decline("")?;
    assert_eq!(
        serde_json::to_value(covered.answer().await?)?,
        serde_json::json!({"decision":"denied","granted":[]})
    );
    let check = r"set -e
test ! -d /proc
test ! -d /home
test ! -e /files/sibling
test ! -w /files/file
test ! -e /files/project/outside
cat /files/project/inside
echo ok >/files/project/answer
python3 -c 'import pathlib; print(pathlib.Path.cwd())'";
    let outcome = branch.execute(check.into(), true).await?;
    assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
    assert_eq!(outcome.output, "hello/work\n");
    assert_eq!(fs::read_to_string(tree.join("answer"))?, "ok\n");
    assert_eq!(
        parent
            .execute("test ! -w /files/project".into(), false)
            .await?
            .exit_code,
        Some(0)
    );
    let saved = branch
        .run(
            super::Action::Save(super::Save {
                path: "/files/project/answer".into(),
                text: "revised\n".into(),
            }),
            true,
        )
        .await?;
    assert_eq!(saved.exit_code, Some(0), "{saved:?}");
    assert_eq!(fs::read_to_string(tree.join("answer"))?, "revised\n");
    let denied = parent
        .run(
            super::Action::Save(super::Save {
                path: "/files/file".into(),
                text: "blocked".into(),
            }),
            true,
        )
        .await?;
    assert_ne!(denied.exit_code, Some(0));
    assert_eq!(fs::read_to_string(&private)?, "private");
    let mut change = branch.review()?;
    change.select("file", &private, true)?;
    change.apply("")?;
    let saved = parent
        .run(
            super::Action::Save(super::Save {
                path: "/files/file".into(),
                text: "direct".into(),
            }),
            true,
        )
        .await?;
    assert_eq!(saved.exit_code, Some(0), "{saved:?}");
    assert_eq!(fs::read_to_string(&private)?, "direct");
    let restarted = Box::leak(Box::new(Desk::new(&profile)));
    restarted.join(child, None, true)?;
    assert_eq!(attached(restarted, child).handles()?, branch.handles()?);
    fs::rename(&tree, home.join("old"))?;
    fs::create_dir(&tree)?;
    assert!(branch.execute("true".into(), true).await.is_err());
    let mut revoke = parent.review()?;
    revoke.remove(1);
    revoke.remove(0);
    revoke.apply("")?;
    assert_eq!(branch.handles()?, [] as [super::Handle; 0]);
    assert_eq!(
        branch
            .execute("test -z \"$(ls -A /files)\"".into(), true)
            .await?
            .exit_code,
        Some(0)
    );
    assert!(Path::new(&private).exists());
    Ok(())
}
