use codex_protocol::ThreadId;
use codex_protocol::pins::PinBoard;
use codex_utils_absolute_path::test_support::PathExt;

use super::StateRuntime;
use crate::SqliteConfig;
use crate::runtime::test_support::test_thread_metadata;

#[tokio::test]
async fn pin_updates_serialize_and_survive_reopen_until_thread_deletion() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path();
    let open = || {
        StateRuntime::init(
            SqliteConfig::new_for_testing(path.abs()),
            "test-provider".to_string(),
        )
    };
    let first = open().await?;
    let thread = ThreadId::new();
    let unrelated = ThreadId::new();
    assert!(first.set_pin(thread, "state", "pending").await.is_err());
    assert_eq!(first.read_pins(thread).await?, PinBoard::default());
    first
        .upsert_thread(&test_thread_metadata(path, thread, path.to_path_buf()))
        .await?;
    let second = open().await?;
    let (left, right) = tokio::join!(
        first.set_pin(thread, "state", "pending"),
        second.set_pin(thread, "phase", "review"),
    );
    let (left, left_changed) = left?;
    let (right, right_changed) = right?;
    assert!(left_changed && right_changed);
    let expected = if left.revision > right.revision {
        left
    } else {
        right
    };
    assert_eq!(expected.revision, 2);
    assert_eq!(expected.pins.len(), 2);
    assert!(first.set_pin(thread, "state", "\x1b[1m").await.is_err());
    assert_eq!(second.read_pins(thread).await?, expected);
    assert_eq!(first.read_pins(unrelated).await?, PinBoard::default());
    first.close().await;
    second.close().await;

    let reopened = open().await?;
    assert_eq!(reopened.read_pins(thread).await?, expected);
    assert!(reopened.set_pin(thread, "phase", "").await?.1);
    let (empty, changed) = reopened.set_pin(thread, "state", "").await?;
    assert!(changed && empty.pins.is_empty());
    assert_eq!(empty.revision, 4);
    assert_eq!(reopened.set_pin(thread, "state", "").await?, (empty, false));
    assert_eq!(reopened.delete_thread(thread).await?, 1);
    assert_eq!(reopened.read_pins(thread).await?, PinBoard::default());
    reopened.close().await;
    Ok(())
}
