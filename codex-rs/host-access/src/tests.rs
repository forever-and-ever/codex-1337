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
                    access: super::Access::Read,
                    admin: false,
                }])
                .is_err()
        );
        assert!(parent.pending_request().is_none());
    }
    let ask = || {
        branch.request(vec![Suggestion {
            reason: "inspect build".into(),
            path: proposal.clone(),
            access: super::Access::Edit,
            admin: false,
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
            access: super::Access::Read,
            admin: false,
        },
        Suggestion {
            reason: "inspect build".into(),
            path: proposal.clone(),
            access: super::Access::Edit,
            admin: false,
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
            access: super::Access::Read,
            admin: false,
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
    let outcome = branch.execute(check).await?;
    assert_eq!(outcome.exit_code, Some(0), "{outcome:?}");
    assert_eq!(outcome.output, "hello/work\n");
    assert_eq!(fs::read_to_string(tree.join("answer"))?, "ok\n");
    assert_eq!(
        parent
            .execute(format!("test -w '{project}' && test ! -w '{file}'"))
            .await?
            .exit_code,
        Some(0)
    );
    let saved = branch
        .run(super::Action::Save(super::Save {
            path: format!("{project}/answer"),
            text: "revised\n".into(),
        }))
        .await?;
    assert_eq!(saved.exit_code, Some(0), "{saved:?}");
    assert_eq!(fs::read_to_string(tree.join("answer"))?, "revised\n");
    let denied = parent
        .run(super::Action::Save(super::Save {
            path: file.clone(),
            text: "blocked".into(),
        }))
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
        .run(super::Action::Save(super::Save {
            path: file.clone(),
            text: "direct".into(),
        }))
        .await?;
    assert_eq!(saved.exit_code, Some(0), "{saved:?}");
    assert_eq!(fs::read_to_string(&private)?, "direct");
    let restarted = Box::leak(Box::new(Desk::new(&profile)));
    restarted.join(child, None, true)?;
    assert_eq!(attached(restarted, child).handles()?, branch.handles()?);
    // Give a fixed job the same starting objects as the interactive family.
    let fixed = Box::leak(Box::new(Desk {
        batch: Some(super::Batch::Files(super::batch::Approved(
            branch.with_table(|_, table| table.clone())?,
        ))),
        ..Desk::new(&profile)
    }));
    fixed.counts().insert(other, (other, 2));
    let job = attached(fixed, other);
    assert_eq!(job.execute("true".into()).await?.exit_code, Some(0));

    let next = home.join("next");
    fs::write(&next, "second")?;
    fs::rename(&next, &private)?;
    assert!(job.execute("true".into()).await.is_err());
    fs::rename(&tree, home.join("old"))?;
    fs::create_dir(&tree)?;
    fs::write(tree.join("read"), "replacement")?;
    let resumed = attached(restarted, child);
    let action = resumed
        .execute(format!(
            "set -e; test ! -e '{project}'; cat '{file}'; echo third >'{file}'"
        ))
        .await?;
    assert_eq!(action.output, "second");
    assert_eq!(fs::read_to_string(&private)?, "third\n");
    assert_eq!(
        serde_json::to_value(resumed.handles()?)?,
        serde_json::json!([
            {"path":file, "tree":false, "write":true},
            {"path":project, "tree":true, "write":true, "unavailable":"Folder replaced."}
        ])
    );

    // A gap keeps the reference. Neither a symlink nor a folder can fill it.
    fs::remove_file(&private)?;
    let absent = format!("test ! -e '{file}' && test ! -e '{project}'");
    assert_eq!(branch.execute(absent.clone()).await?.exit_code, Some(0));
    symlink(tree.join("read"), &private)?;
    assert_eq!(branch.execute(absent.clone()).await?.exit_code, Some(0));
    fs::remove_file(&private)?;
    fs::create_dir(&private)?;
    assert_eq!(branch.execute(absent).await?.exit_code, Some(0));
    fs::remove_dir(&private)?;
    fs::write(&private, "fourth")?;
    assert_eq!(
        branch.execute(format!("cat '{file}'")).await?.output,
        "fourth"
    );

    // Simulate a different mount of the very same device.
    {
        let mut db = desk.lock()?;
        let grant = db
            .ledger
            .tables
            .get_mut(&parent.id)
            .expect("table")
            .grants
            .get_mut(private.to_str().expect("fixture"))
            .expect("file");
        let mut parts = grant.binding.identity.split(':').collect::<Vec<_>>();
        parts[1] = "0";
        grant.binding.identity = parts.join(":");
        desk.publish(&db)?;
    }
    assert_eq!(
        serde_json::to_value(branch.handles()?)?[0]["unavailable"],
        "Mount changed."
    );
    assert_eq!(
        branch
            .execute(format!("test ! -e '{file}'"))
            .await?
            .exit_code,
        Some(0)
    );
    let mut revoke = parent.review()?;
    revoke.remove(1);
    revoke.remove(0);
    revoke.apply("")?;
    assert_eq!(branch.handles()?, [] as [super::Handle; 0]);
    assert_eq!(
        branch
            .execute("test -z \"$(ls -A /files)\"".into())
            .await?
            .exit_code,
        Some(0)
    );
    assert!(Path::new(&private).exists());
    Ok(())
}

// Exercise the same interpreter and sealed mounts with synthetic attendance:
// neither approval of the folder nor editing the copy may modify a source.
#[tokio::test]
async fn reviewed_system_changes_are_bound_to_originals_and_working_copies() -> Result<()> {
    let fixture = tempdir()?;
    let home = fixture.path().canonicalize()?;
    let profile = home.join("profile");
    let desktop = home.join("system");
    fs::create_dir(&desktop)?;
    let a = desktop.join("a");
    let b = desktop.join("b");
    let link = desktop.join("link");
    fs::write(&a, "original\n")?;
    fs::write(&b, "second\n")?;
    symlink(&a, &link)?;
    let desk = Box::leak(Box::new(Desk::new(&profile)));
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    desk.join(id, None, false)?;
    desk.join(other, Some(id), false)?;
    let user = attached(desk, id);
    let agent = attached(desk, other);
    let suggestion = |path: &Path, access| Suggestion {
        path: path.display().to_string(),
        reason: "test".into(),
        access,
        admin: true,
    };
    let ask = agent.request(vec![suggestion(&desktop, super::Access::List)])?;
    user.review()?.apply("")?;
    let listing = serde_json::to_value(ask.answer().await?)?;
    assert_eq!(
        listing["granted"][0]["entries"],
        serde_json::json!([
            {"name":"a","kind":"file"},{"name":"b","kind":"file"},{"name":"link","kind":"link"}
        ])
    );
    assert_eq!(agent.execute("ls -A /files".into()).await?.output, "");
    let ask = agent.request(vec![
        suggestion(&a, super::Access::Edit),
        suggestion(&b, super::Access::Read),
        suggestion(&link, super::Access::Edit),
    ])?;
    user.review()?.apply("")?;
    let reply = serde_json::to_value(ask.answer().await?)?;
    assert_eq!(reply["granted"][0]["snapshot"], "root_edit");
    assert_eq!(reply["granted"][1]["write"], false);
    assert_eq!(reply["errors"][0]["path"], link.display().to_string());
    let a_copy = format!("/files{}", a.display());
    let b_copy = format!("/files{}", b.display());
    let edited = agent.execute(format!("set -e; cat '{b_copy}'; test ! -w '{b_copy}'; echo staged > '{a_copy}'; echo '{{\"edits\":{{}}}}'")).await?;
    assert_eq!(edited.exit_code, Some(0), "{edited:?}");
    assert!(edited.output.starts_with("second\n"));
    assert_eq!(fs::read_to_string(&a)?, "original\n");
    let invalid = agent.execute(format!("printf '\\0' > '{a_copy}'")).await;
    assert!(
        invalid
            .as_ref()
            .is_err_and(anyhow::Error::is::<super::CopyFailure>)
    );
    let denied = agent.request_install()?;
    user.review()?.decline("")?;
    assert!(matches!(
        denied.answer().await?,
        super::Decision::Denied { .. }
    ));
    let request = agent.request_install()?;
    let stale = user.review()?;
    assert_eq!(
        stale.changes().next(),
        Some((a.to_str().expect("fixture"), "original\n", "staged\n", None))
    );
    let save = agent
        .run(super::Action::Save(super::Save {
            path: a_copy.clone(),
            text: "final\n".into(),
        }))
        .await?;
    assert_eq!(save.exit_code, Some(0), "{save:?}");
    assert!(stale.install().is_err());
    drop(request);
    assert_eq!(fs::read_to_string(&a)?, "original\n");
    let approve = agent.request_install()?;
    user.review()?.install()?;
    assert_eq!(
        serde_json::to_value(approve.answer().await?)?,
        serde_json::json!({"decision":"installed","paths":[a_copy]})
    );
    assert_eq!(fs::read_to_string(&a)?, "final\n");
    assert!(agent.request_install().is_err());
    // A missing or changed parent must never be created or substituted.
    let parent = desktop.join("target");
    fs::create_dir(&parent)?;
    let created = parent.join("file");
    let ask = agent.request(vec![suggestion(&created, super::Access::Create)])?;
    user.review()?.apply("")?;
    ask.answer().await?;
    let review = agent.request_install()?;
    fs::rename(&parent, desktop.join("original"))?;
    fs::create_dir(&parent)?;
    let approval = user.review()?;
    assert!(approval.install().is_err());
    assert!(!created.exists());
    drop(review);
    let mut remove = user.review()?;
    let idx = remove
        .rows()
        .iter()
        .position(|r| r.path() == created)
        .expect("new file");
    remove.remove(idx);
    assert!(remove.discards_edits());
    remove.apply("")?;
    assert!(agent.request_install().is_err());
    let private = desktop.join("new");
    let public = desktop.join("public");
    let ask = agent.request(vec![
        suggestion(&private, super::Access::Create),
        suggestion(&public, super::Access::Create),
        suggestion(&a, super::Access::Create),
        suggestion(&desktop.join("absent/child"), super::Access::Create),
    ])?;
    user.review()?.apply("")?;
    let result = serde_json::to_value(ask.answer().await?)?;
    assert_eq!(result["granted"][0]["snapshot"], "root_create");
    assert_eq!(result["errors"].as_array().expect("errors").len(), 2);
    assert!(!desktop.join("absent").exists());
    let new_copy = format!("/files{}", private.display());
    let save = agent
        .run(super::Action::Save(super::Save {
            path: new_copy,
            text: "private\n".into(),
        }))
        .await?;
    assert_eq!(save.exit_code, Some(0));
    let review = agent.request_install()?;
    let mut draft = user.review()?;
    assert!(
        draft
            .changes()
            .all(|(_, _, _, mode)| mode == Some(super::CreationMode::Private))
    );
    draft.creation_mode(
        public.to_str().expect("fixture"),
        super::CreationMode::Readable,
    );
    assert!(!private.exists());
    fs::write(&public, "other\n")?;
    assert!(draft.install().is_err());
    assert_eq!(fs::read_to_string(&public)?, "other\n");
    assert!(!private.exists());
    fs::remove_file(&public)?;
    draft.install()?;
    review.answer().await?;
    assert_eq!(fs::read_to_string(&private)?, "private\n");
    assert_eq!(fs::read_to_string(&public)?, "");
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&private)?.permissions()) & 0o7777,
        0o600
    );
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&public)?.permissions()) & 0o7777,
        0o644
    );
    assert!(agent.request_install().is_err());
    let refresh = agent.request(vec![suggestion(&b, super::Access::Edit)])?;
    user.review()?.apply("")?;
    refresh.answer().await?;
    agent
        .execute(format!("echo third > '{a_copy}'; echo fourth > '{b_copy}'"))
        .await?;
    let request = agent.request_install()?;
    let review = user.review()?;
    fs::write(&b, "external\n")?;
    assert!(review.install().is_err());
    assert_eq!(fs::read_to_string(&a)?, "final\n");
    assert_eq!(fs::read_to_string(&b)?, "external\n");
    drop(request);
    assert!(!fs::read_to_string(desk.root.join("families.json"))?.contains("system"));
    let fresh = Box::leak(Box::new(Desk::new(&profile)));
    fresh.join(id, None, true)?;
    assert_eq!(attached(fresh, id).handles()?, [] as [super::Handle; 0]);
    Ok(())
}
