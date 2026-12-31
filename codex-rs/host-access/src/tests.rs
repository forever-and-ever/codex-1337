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
    let file = format!("/files{}", private.display());
    let project = format!("/files{}", tree.display());
    let proposal = home.join("missing").display().to_string();
    for invalid in ["", "a name", "/a/../b", "//example", "no\n"] {
        assert!(
            branch
                .request(vec![Suggestion {
                    path: invalid.into(),
                    reason: "inspect build".into(),
                    read_only: true,
                }])
                .is_err()
        );
        assert!(!parent.waiting());
    }
    let ask = || {
        branch.request(vec![Suggestion {
            reason: "inspect build".into(),
            path: proposal.clone(),
            read_only: false,
        }])
    };
    let indirect = home.join("indirect");
    symlink(&tree, &indirect)?;
    symlink("read", tree.join("inside"))?;
    symlink(&private, tree.join("outside"))?;
    let mut setup = parent.review()?;
    assert!(setup.select(0, &profile).is_err());
    assert!(setup.select(0, &indirect).is_err());
    assert!(setup.select(0, &indirect.join("read")).is_err());
    setup.select(0, &private)?;
    setup.toggle(0);
    setup.apply("")?;
    // Earlier Host versions stored a private name, not a desktop path.
    {
        let mut db = desk.lock()?;
        let grants = &mut db.ledger.tables.get_mut(&parent.id).expect("table").grants;
        let entry = grants
            .remove(private.to_str().expect("UTF-8 fixture"))
            .expect("file");
        grants.insert("old".into(), entry);
        desk.publish(&db)?;
    }
    assert_eq!(parent.handles()?[0].path, "/files/old");
    let mut manual = parent.review()?;
    assert!(manual.rows()[0].named());
    manual.select(0, &private)?;
    assert_eq!(parent.handles()?[0].path, "/files/old");
    manual.apply("")?;
    assert_eq!(parent.handles()?[0].path, file);
    let stale = parent.review()?;
    let pending = branch.request(vec![
        Suggestion {
            reason: "inspect link".into(),
            path: indirect.display().to_string(),
            read_only: true,
        },
        Suggestion {
            reason: "inspect build".into(),
            path: proposal.clone(),
            read_only: false,
        },
    ])?;
    let mut review = parent.review()?;
    review.select(1, &tree)?;
    review.apply("Only the project.")?;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        serde_json::json!({
            "decision":"approved", "note":"Only the project.",
            "errors":[{"path":indirect,"error":"Symlink in path. Choose the real location."}],
            "substituted":[{"requested":proposal,"granted":project}],
            "granted":[{"path":project, "tree":true, "write":true}]
        })
    );
    assert_eq!(branch.handles()?.len(), 2);
    assert!(stale.apply("").is_err());
    assert_eq!(sibling.handles()?, [] as [super::Handle; 0]);
    let canceled = ask()?;
    let mut old = parent.review()?;
    old.select(0, &tree)?;
    old.toggle(0);
    drop(canceled);
    assert!(old.apply("").is_err());

    let covered = || {
        branch.request(vec![Suggestion {
            reason: "Review just this file".into(),
            path: tree.join("read").display().to_string(),
            read_only: true,
        }])
    };
    let before = parent.review()?;
    let pending = covered()?;
    parent.review()?.apply("Already there.")?;
    assert_eq!(
        serde_json::to_value(pending.answer().await?)?,
        serde_json::json!({
            "decision":"approved","granted":[],"note":"Already there.",
            "errors":[{"path":tree.join("read"),"error":"Already shared through a folder."}]
        })
    );
    // An error-only decision leaves the table revision alone.
    before.apply("")?;
    let covered = covered()?;
    let mut draft = parent.review()?;
    draft.remove(0);
    assert_eq!(draft.retained(), Some(tree.as_path()));
    assert!(draft.apply("").is_err());
    draft.decline("")?;
    assert_eq!(
        serde_json::to_value(covered.answer().await?)?,
        serde_json::json!({"decision":"denied","granted":[]})
    );
    let check = format!(
        r"set -e
test ! -d /proc
test ! -d /home
test ! -e /files{}/private
test ! -w '{file}'
test ! -w /files{}
test ! -e '{project}/outside'
cat '{project}/inside'
echo ok >'{project}/answer'
python3 -c 'import pathlib; print(pathlib.Path.cwd())'",
        home.display(),
        home.display()
    );
    let outcome = branch.execute(check, true).await?;
    assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
    assert_eq!(outcome.output, "hello/work\n");
    assert_eq!(fs::read_to_string(tree.join("answer"))?, "ok\n");
    assert_eq!(
        parent
            .execute(format!("test ! -w '{project}'"), false)
            .await?
            .exit_code,
        Some(0)
    );
    let saved = branch
        .run(
            super::Action::Save(super::Save {
                path: format!("{project}/answer"),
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
                path: file.clone(),
                text: "blocked".into(),
            }),
            true,
        )
        .await?;
    assert_ne!(denied.exit_code, Some(0));
    assert_eq!(fs::read_to_string(&private)?, "private");
    let mut change = branch.review()?;
    let pos = change
        .rows()
        .iter()
        .position(|row| row.path() == private)
        .expect("file grant");
    change.toggle(pos);
    change.apply("")?;
    let saved = parent
        .run(
            super::Action::Save(super::Save {
                path: file.clone(),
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
