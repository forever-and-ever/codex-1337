use super::super::TranscriptView;
use super::super::tests::render;
use super::super::tests::text;
use super::*;
use crate::history_cell::PlanSource;
use crate::history_cell::new_plan_from_source;
use crate::history_cell::new_proposed_plan;
use crate::transcript_view::ViewAction;
use crossterm::event::KeyModifiers;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use std::path::Path;

fn completed(source: &str) -> Arc<dyn HistoryCell> {
    Arc::new(new_proposed_plan(source.to_owned(), Path::new("/tmp")))
}

fn click_tab(
    view: &mut TranscriptView,
    cells: &[Arc<dyn HistoryCell>],
    index: usize,
    tab: PlanView,
) {
    let (point, control) = view
        .visible
        .iter()
        .enumerate()
        .filter(|(_, row)| row.index == index)
        .find_map(|(screen_row, row)| {
            let (local_row, columns, _) = row.layout.fold_position(&FoldTarget::PlanView(tab))?;
            (row.row == local_row).then_some((u16::try_from(screen_row).unwrap(), columns.start))
        })
        .expect("plan tab is visible");
    assert!(matches!(
        view.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: control,
                row: point,
                modifiers: KeyModifiers::NONE,
            },
            cells,
        ),
        Some(ViewAction::Changed)
    ));
}

#[test]
fn inline_plan_views_compare_full_sources_independently_of_their_tabs() {
    let common = "**Shared opening**\n\nContext one\n\nContext two\n\nContext three\n\n";
    let original = completed(&format!("{common}Ship the first strategy\n"));
    let revision = completed(&format!("{common}Ship the second strategy\n"));
    let final_plan = completed(&format!("{common}Ship the third strategy\n"));
    let cells = [
        original,
        revision,
        final_plan,
        completed(&format!("{common}Ship the third strategy\n")),
    ];
    let mut view = TranscriptView::default();

    let initial = text(&render(&mut view, &cells, 100, 52));
    assert_eq!(initial.matches("Shared opening").count(), 1, "{initial}");
    assert_eq!(initial.matches("[raw]").count(), 3, "{initial}");
    assert!(initial.contains("− Ship the second strategy"), "{initial}");
    assert!(
        initial.contains("No textual changes from the previous plan."),
        "{initial}"
    );

    click_tab(&mut view, &cells, 1, PlanView::Raw);
    let raw = text(&render(&mut view, &cells, 100, 52));
    assert_eq!(raw.matches("Shared opening").count(), 2, "{raw}");
    assert!(raw.contains("− Ship the second strategy"), "{raw}");
    assert!(!raw.contains("− Ship the first strategy"), "{raw}");
    assert!(raw.contains("+ Ship the third strategy"), "{raw}");
    assert_eq!(
        cells[1].copy_source(),
        Some(format!("{common}Ship the second strategy\n").as_str())
    );

    click_tab(&mut view, &cells, 1, PlanView::Diff);
    assert_eq!(text(&render(&mut view, &cells, 100, 52)), initial);
}

#[test]
fn inline_plan_views_update_when_an_authoritative_predecessor_arrives_or_is_replaced() {
    let mut cells = vec![
        Arc::new(new_plan_from_source(
            PlanSource::Interrupted("Draft discarded by the server".into()),
            Path::new("/tmp"),
        )) as Arc<dyn HistoryCell>,
        completed("Ship the current strategy\n"),
    ];
    let mut view = TranscriptView::default();
    let cold = text(&render(&mut view, &cells, 80, 30));
    assert!(cold.contains("Ship the current strategy"), "{cold}");
    assert!(!cold.contains("[diff]"), "{cold}");

    cells.insert(0, completed("Ship the previous strategy\n"));
    view.history_loaded(&cells, 0..1);
    let hydrated = text(&render(&mut view, &cells, 80, 30));
    assert_eq!(hydrated.matches("[diff]").count(), 1, "{hydrated}");
    assert!(
        hydrated.contains("Ship the current strategy")
            && !hydrated.contains("− Ship the previous strategy"),
        "{hydrated}"
    );
    click_tab(&mut view, &cells, 2, PlanView::Diff);
    assert!(text(&render(&mut view, &cells, 80, 30)).contains("− Ship the previous strategy"));
    assert!(!hydrated.contains("− Draft discarded"), "{hydrated}");

    let replacement = completed("Ship the corrected strategy\n");
    view.replace_range(&cells, 0..1, &replacement);
    cells[0] = replacement;
    for width in [80, 64] {
        let reflowed = text(&render(&mut view, &cells, width, 30));
        assert!(
            reflowed.contains("− Ship the corrected strategy"),
            "{reflowed}"
        );
        assert!(
            !reflowed.contains("Ship the previous strategy"),
            "{reflowed}"
        );
    }
}
