use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use codex_protocol::ThreadId;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

use super::AppEvent;
use super::AppEventSender;
use super::Event;
use super::Focus;
use super::Phase;
use super::ReviewKey;
use super::ReviewNote;
use super::ReviewView;
use super::TuiEvent;

#[test]
fn dragging_over_an_existing_note_creates_a_second_note_and_send_waits_for_save() -> Result<()> {
    let mut review = ReviewDriver::new(
        "alpha 界 target",
        vec![note(4, 0, "alpha 界", "Existing note")],
    );
    review.paint();
    let left = review.source(1)?;
    let right = review.source(6)?;
    review.mouse(MouseEventKind::Down(MouseButton::Left), left);
    review.mouse(MouseEventKind::Drag(MouseButton::Left), right);
    review.mouse(MouseEventKind::Up(MouseButton::Left), right);
    review.mouse(MouseEventKind::Down(MouseButton::Right), right);
    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(review.events.try_recv().is_err());
    review
        .view
        .input(TuiEvent::Paste("First\r\nsecond".to_owned()));
    review.key(KeyCode::Enter, KeyModifiers::SHIFT);
    review.key(KeyCode::Char('!'), KeyModifiers::NONE);
    review.key(KeyCode::Enter, KeyModifiers::NONE);

    let (before, after) = review.take_save()?;
    assert_eq!(before, [note(4, 0, "alpha 界", "Existing note")]);
    assert_eq!(
        after,
        [before[0].clone(), note(5, 1, "lpha 界", "First\nsecond\n!")]
    );
    assert_eq!(review.view.notes, before);
    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(review.events.try_recv().is_err());

    review
        .view
        .saved(Err("Storage is not available".to_owned()));
    assert!(matches!(review.view.phase, Phase::Ready(Focus::Editor(_))));
    assert_eq!(review.view.notes, before);
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(review.take_save()?, (before, after.clone()));
    review.view.saved(Ok(()));
    assert_eq!(review.view.browse.active_note, Some(5));

    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    review.key(KeyCode::Esc, KeyModifiers::NONE);
    let AppEvent::PlanReview(Event::Send {
        markdown, notes, ..
    }) = review.events.try_recv()?
    else {
        return Err(anyhow!("expected a batched send"));
    };
    assert_eq!(markdown, "alpha 界 target");
    assert_eq!(notes, after);
    assert!(!review.view.is_done());
    assert!(review.events.try_recv().is_err());

    review
        .view
        .send_failed("The conversation is busy".to_owned());
    assert!(matches!(review.view.phase, Phase::Ready(Focus::Plan)));
    assert_eq!(review.view.notes, notes);
    review.key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(review.view.is_done());
    Ok(())
}

#[test]
fn overlapping_notes_are_distinct_keyboard_targets_and_new_selection_can_be_cancelled() -> Result<()>
{
    let first = note(1, 0, "alpha", "First");
    let second = note(2, 3, "ha beta", "Second");
    let third = note(3, 11, "界e\u{301}cho", "Third");
    let mut review = ReviewDriver::new(
        "alpha beta 界e\u{301}cho",
        vec![first.clone(), second.clone(), third.clone()],
    );

    review.paint();
    let overlap = review.source(4)?;
    review.mouse(MouseEventKind::Down(MouseButton::Left), overlap);
    review.mouse(MouseEventKind::Up(MouseButton::Left), overlap);
    review.key(KeyCode::Down, KeyModifiers::NONE);
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    let Phase::Ready(Focus::Editor(editor)) = &review.view.phase else {
        return Err(anyhow!(
            "expected the editor for the second overlapping note"
        ));
    };
    assert_eq!(editor.text(), second.text);
    review.key(KeyCode::Char('!'), KeyModifiers::NONE);
    review.key(KeyCode::Esc, KeyModifiers::NONE);

    review.key(KeyCode::Tab, KeyModifiers::NONE);
    review.key(KeyCode::Down, KeyModifiers::NONE);
    review.key(KeyCode::Delete, KeyModifiers::NONE);
    let (before, after) = review.take_save()?;
    assert_eq!(before, [first.clone(), second, third.clone()]);
    assert_eq!(after, [first, third.clone()]);
    review.view.saved(Ok(()));

    review.key(KeyCode::Tab, KeyModifiers::NONE);
    review.key(KeyCode::Down, KeyModifiers::NONE);
    review.key(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(review.view.browse.caret, third.range.start);
    assert_eq!(review.view.browse.active_note, Some(3));
    review.key(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(review.view.browse.selection(), Some(11..14));
    review.key(KeyCode::Right, KeyModifiers::SHIFT);
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(review.view.phase, Phase::Ready(Focus::Editor(_))));
    review.key(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(review.view.browse.selection(), Some(11..17));
    assert!(review.events.try_recv().is_err());
    Ok(())
}

struct ReviewDriver {
    view: ReviewView,
    events: UnboundedReceiver<AppEvent>,
}

impl ReviewDriver {
    fn new(markdown: &str, notes: Vec<ReviewNote>) -> Self {
        let (tx, events) = unbounded_channel();
        let key = ReviewKey {
            backend: "local".to_owned(),
            thread_id: ThreadId::new(),
            item_id: "plan".to_owned(),
        };
        Self {
            view: ReviewView::new(key, markdown.to_owned(), notes, AppEventSender::new(tx)),
            events,
        }
    }

    fn paint(&mut self) {
        let area = Rect::new(0, 0, 100, 30);
        self.view.paint(area, &mut Buffer::empty(area));
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.view
            .input(TuiEvent::Key(KeyEvent::new(code, modifiers)));
    }

    fn mouse(&mut self, kind: MouseEventKind, point: Position) {
        self.view.input(TuiEvent::Mouse(MouseEvent {
            kind,
            column: point.x,
            row: point.y,
            modifiers: KeyModifiers::NONE,
        }));
    }

    fn source(&self, byte: usize) -> Result<Position> {
        let area = self.view.geometry.source;
        (area.y..area.bottom())
            .flat_map(|y| (area.x..area.right()).map(move |x| Position::new(x, y)))
            .find(|p| {
                self.view
                    .geometry
                    .source_hit(p.x, p.y)
                    .is_some_and(|r| r.contains(&byte))
            })
            .with_context(|| format!("the plan showed no source cell for byte {byte}"))
    }

    fn take_save(&mut self) -> Result<(Vec<ReviewNote>, Vec<ReviewNote>)> {
        let AppEvent::PlanReview(Event::Save { before, after, .. }) = self.events.try_recv()?
        else {
            return Err(anyhow!("expected a draft save"));
        };
        Ok((before, after))
    }
}

fn note(id: u64, start: usize, quote: &str, text: &str) -> ReviewNote {
    ReviewNote {
        id,
        range: start..start + quote.len(),
        quote: quote.to_owned(),
        text: text.to_owned(),
    }
}
