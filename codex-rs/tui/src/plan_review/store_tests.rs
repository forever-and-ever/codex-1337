use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::sync::Barrier;
use std::thread;

use anyhow::Result;
use anyhow::ensure;
use codex_protocol::ThreadId;

use super::REVIEW_DIR;
use super::ReviewKey;
use super::ReviewNote;
use super::feedback;
use super::load;
use super::save;

fn key() -> ReviewKey {
    ReviewKey {
        backend: "../ssh/backend".to_string(),
        thread_id: ThreadId::new(),
        item_id: "../../plan".to_string(),
    }
}

fn note(id: u64, start: usize, quote: &str, text: &str) -> ReviewNote {
    ReviewNote {
        id,
        range: start..start + quote.len(),
        quote: quote.to_string(),
        text: text.to_string(),
    }
}

#[test]
fn only_one_window_can_replace_the_same_review_snapshot() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let key = key();
    let markdown = "plan\nother";
    ensure!(
        load(home, &key, markdown)
            .map_err(anyhow::Error::msg)?
            .is_empty()
    );

    let candidates = [note(1, 0, "plan", "first"), note(1, 0, "plan", "second")];
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let writers = candidates.each_ref().map(|candidate| {
            let barrier = &barrier;
            let key = &key;
            scope.spawn(move || {
                barrier.wait();
                save(home, key, markdown, &[], std::slice::from_ref(candidate))
            })
        });
        writers.map(|writer| {
            writer
                .join()
                .map_err(|_| anyhow::anyhow!("review writer panicked"))
        })
    });
    let [first, second] = results;
    let [first, second] = [first?, second?];
    let winner = match (first, second) {
        (Ok(()), Err(_)) => &candidates[0],
        (Err(_), Ok(())) => &candidates[1],
        pair => anyhow::bail!("expected one winner and one stale window: {pair:?}"),
    };
    let stored = load(home, &key, markdown).map_err(anyhow::Error::msg)?;
    assert_eq!(stored, std::slice::from_ref(winner));
    assert!(load(home, &key, "plan\nother changed").is_err());
    assert!(save(home, &key, "plan\nother changed", &stored, &[]).is_err());

    for different in [
        ReviewKey {
            backend: "../different/backend".to_string(),
            ..key.clone()
        },
        ReviewKey {
            thread_id: ThreadId::new(),
            ..key.clone()
        },
        ReviewKey {
            item_id: "../../different".to_string(),
            ..key.clone()
        },
    ] {
        ensure!(
            load(home, &different, markdown)
                .map_err(anyhow::Error::msg)?
                .is_empty()
        );
    }
    let directory = home.join(REVIEW_DIR);
    let path = directory.join(key.filename());
    assert_eq!(fs::metadata(directory)?.permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    fs::rename(&path, path.with_extension("moved"))?;
    symlink(path.with_extension("moved"), &path)?;
    assert!(load(home, &key, markdown).is_err());
    Ok(())
}

#[test]
fn feedback_distinguishes_equal_quotes_and_rejects_invalid_anchors() -> Result<()> {
    let markdown = "# Deploy\n~~~\n# fake heading\n~~~\nλ same and same\nabove\nbelow";
    let first = markdown
        .match_indices("same")
        .next()
        .map(|(start, _)| start);
    let second = markdown.rfind("same");
    let multiline = markdown.find("above\nbelow");
    let (Some(first), Some(second), Some(multiline)) = (first, second, multiline) else {
        anyhow::bail!("fixture lacks repeated prose");
    };
    let notes = [
        note(2, second, "same", "Rewrite the second occurrence."),
        note(9, multiline, "above\nbelow", "Reorder these lines."),
        note(5, first, "same", "Keep the first occurrence."),
    ];

    let message = feedback(markdown, &notes).map_err(anyhow::Error::msg)?;
    let (Some(first_section), Some(second_section)) = (
        message.find("Note 5 — source line 5, column 3"),
        message.find("Note 2 — source line 5, column 12"),
    ) else {
        anyhow::bail!("missing distinct locations: {message}");
    };
    ensure!(first_section < second_section);
    assert!(message.contains("under \"# Deploy\""));
    assert!(!message.contains("fake heading"));
    assert!(message[first_section..second_section].contains("> same\n\nFeedback: Keep"));
    assert!(message[second_section..].contains("> same\n\nFeedback: Rewrite"));
    assert!(message[second_section..].contains("> above\n> below\n\nFeedback: Reorder"));
    assert!(feedback(markdown, &[note(1, first + 1, "same", "write")]).is_err());
    assert!(feedback("λ", &[note(1, 1, "λ", "write")]).is_err());
    Ok(())
}
