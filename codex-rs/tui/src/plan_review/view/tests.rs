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

use crate::keymap::RuntimeKeymap;
use crate::plan_diff::PlanDiff;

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
        "alpha [界](https://example.test) target",
        vec![note(4, 0, "alpha [界", "Existing note")],
    );
    review.paint();
    let left = review.source(1)?;
    let right = review.source(7)?;
    assert!(
        review.source(12).is_err(),
        "link target must not be painted"
    );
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
    assert_eq!(before, [note(4, 0, "alpha [界", "Existing note")]);
    assert_eq!(
        after,
        [
            before[0].clone(),
            note(5, 1, "lpha [界", "First\nsecond\n!")
        ]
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
    review.key(KeyCode::Char('v'), KeyModifiers::NONE);
    review.paint();
    review.source(12).context("source view exposes the URL")?;
    review.key(KeyCode::Char('v'), KeyModifiers::NONE);
    review.paint();
    assert!(review.source(12).is_err());

    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    review.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    review.key(KeyCode::Esc, KeyModifiers::NONE);
    let AppEvent::PlanReview(Event::Send {
        markdown, notes, ..
    }) = review.events.try_recv()?
    else {
        return Err(anyhow!("expected a batched send"));
    };
    assert_eq!(markdown, "alpha [界](https://example.test) target");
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

#[test]
fn a_revision_starts_at_changes_and_only_current_text_can_be_annotated() -> Result<()> {
    let previous = "# Plan\n\nRemove this\nA\nB\nC\nD\nE\nF\nG\nH\nI\nJ\nShip red";
    let current = "# Plan\n\nA\nB\nC\nD\nE\nF\nG\nH\nI\nJ\nShip 🐋 now";
    let mut review = ReviewDriver::new(current, Vec::new());
    review.key(KeyCode::Char('z'), KeyModifiers::NONE);
    review.compare(previous);
    assert!(review.rendered_text().contains("Changes 1/2"));
    assert!(review.rendered_text().contains("Remove this"));

    review.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(review.rendered_text().contains("Changes 1/2"));
    assert!(review.events.try_recv().is_err());
    review.key(KeyCode::Char(']'), KeyModifiers::NONE);
    assert!(review.rendered_text().contains("Changes 2/2"));
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(review.rendered_text().contains("Ship 🐋"));

    review.key(KeyCode::End, KeyModifiers::SHIFT);
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    review
        .view
        .input(TuiEvent::Paste("Confirm destination".into()));
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    let (_, after) = review.take_save()?;
    let start = current.find("Ship").context("current passage")?;
    assert_eq!(
        after,
        [note(1, start, "Ship 🐋 now", "Confirm destination")]
    );
    Ok(())
}

#[test]
fn comparison_arrival_does_not_interrupt_an_in_progress_selection() -> Result<()> {
    let mut review = ReviewDriver::new("New version", Vec::new());
    review.paint();
    let start = review.source(0)?;
    let end = review.source(2)?;
    review.mouse(MouseEventKind::Down(MouseButton::Left), start);

    review.compare("Previous version");
    assert!(review.rendered_text().contains("d: changes"));
    review.mouse(MouseEventKind::Drag(MouseButton::Left), end);
    review.mouse(MouseEventKind::Up(MouseButton::Left), end);
    review.mouse(MouseEventKind::Down(MouseButton::Right), end);
    review.view.input(TuiEvent::Paste("A note".into()));
    review.key(KeyCode::Enter, KeyModifiers::NONE);
    let (_, after) = review.take_save()?;
    assert_eq!(after, [note(1, 0, "New", "A note")]);

    review.view.saved(Ok(()));
    review.key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(review.rendered_text().contains("Changes 1/1"));
    review.key(KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(review.rendered_text().contains("d: changes"));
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

    fn compare(&mut self, previous: &str) {
        let diff = PlanDiff::between(previous, self.view.markdown());
        self.view
            .set_comparison(Ok(Some(diff)), RuntimeKeymap::defaults().pager.clone());
    }

    fn paint(&mut self) {
        self.render_buffer();
    }

    fn rendered_text(&mut self) -> String {
        self.render_buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    fn render_buffer(&mut self) -> Buffer {
        let area = Rect::new(0, 0, 100, 30);
        let mut buf = Buffer::empty(area);
        self.view.paint(area, &mut buf);
        buf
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
