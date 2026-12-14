use super::*;

fn note(id: u64, range: Range<usize>, source: &str, text: &str) -> ReviewNote {
    ReviewNote {
        id,
        quote: source[range.clone()].to_owned(),
        range,
        text: text.to_owned(),
    }
}

#[test]
fn maps_markdown_bytes_through_wrapping_and_overlapping_graphemes() {
    let source = "**repeat** repeat 界e\u{301}\r\n";
    let notes = [
        note(1, 11..21, source, "Review the second occurrence"),
        note(2, 18..24, source, "Review both Unicode graphemes"),
    ];
    let area = Rect::new(2, 3, 16, 20);
    let mut document = Document::new(source);
    let mut buf = Buffer::empty(area);
    let render = document.paint(
        area,
        &mut buf,
        PaintState {
            notes: &notes,
            source_top: 0,
            selection: None,
            active: None,
            ledger_top: 0,
        },
    );

    assert_eq!(buf[(2, 3)].symbol(), "r");
    assert!(
        buf[(2, 3)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    assert_eq!(render.source_hit(2, 3), Some(2..3));
    assert_eq!(render.source_hit(2, 4), Some(11..12));
    assert_eq!(render.source_hit(9, 4), Some(18..21));
    assert_eq!(render.source_hit(10, 4), Some(18..21));
    assert_eq!(render.source_hit(11, 4), Some(21..24));
    assert_eq!(render.source_hit(12, 4), Some(24..26));
    assert_eq!(render.source_position(19), Some((1, 7)));
    assert_eq!(render.source_offset(1, 8), Some(18));
    assert_eq!(render.source_offset(1, u16::MAX), Some(24));
    assert_eq!(render.source_cursor(21), Some((11, 4)));
    assert_eq!(document.adjacent(18, true), Some(18..21));
    assert_eq!(document.adjacent(21, true), Some(21..24));
    assert_eq!(document.adjacent(21, false), Some(18..21));

    assert_ne!(buf[(2, 4)].bg, buf[(9, 4)].bg);
    assert_ne!(buf[(9, 4)].bg, buf[(11, 4)].bg);

    assert_eq!(render.note_hit(14, 4), Some(1));
    assert_eq!(render.note_hit(16, 4), Some(2));
    assert_eq!(render.source_hit(14, 4), None);

    let hybrid = buf[(9, 4)].bg;
    document.paint(
        area,
        &mut buf,
        PaintState {
            notes: &notes,
            source_top: 0,
            selection: None,
            active: Some(2),
            ledger_top: 0,
        },
    );
    assert_eq!(buf[(9, 4)].bg, buf[(11, 4)].bg);
    assert_eq!(buf[(9, 4)].underline_color, hybrid);
    assert!(
        buf[(9, 4)]
            .modifier
            .contains(ratatui::style::Modifier::UNDERLINED)
    );
}

#[test]
fn the_ledger_is_bounded_but_its_offscreen_notes_have_scroll_targets() {
    let source = "a complete plan\n";
    let notes = (1..=15)
        .map(|id| note(id, 0..1, source, "Change this action"))
        .collect::<Vec<_>>();
    let area = Rect::new(0, 0, 60, 30);
    let mut document = Document::new(source);
    let mut buf = Buffer::empty(area);

    let paint = |document: &mut Document, buf: &mut Buffer, ledger_top| {
        document.paint(
            area,
            buf,
            PaintState {
                notes: &notes,
                source_top: 0,
                selection: None,
                active: Some(15),
                ledger_top,
            },
        )
    };
    let first = paint(&mut document, &mut buf, 0);
    assert_eq!(first.ledger.height, 8);
    assert_eq!(first.note_hit(first.ledger.x, first.ledger.y), Some(1));
    assert_eq!(first.note_row(15), Some(14));

    let last = paint(
        &mut document,
        &mut buf,
        first.note_row(15).unwrap_or_default(),
    );
    assert_eq!(last.ledger, first.ledger);
    assert_eq!(
        last.note_hit(last.ledger.x, last.ledger.bottom() - 1),
        Some(15)
    );
    assert_eq!(last.source_hit(last.source.x, last.source.y), Some(0..1));
    assert_ne!(last.source.bottom(), area.bottom());
}

#[test]
fn the_rail_uses_physical_proportions_not_only_column_count() {
    let area = Rect::new(0, 0, 100, 32);
    let rail = Panes::split(
        area,
        Aspect {
            width: 1,
            height: 2,
        },
    );
    let tray = Panes::split(
        area,
        Aspect {
            width: 1,
            height: 3,
        },
    );
    assert!(rail.ledger.x > rail.source.right());
    assert!(tray.ledger.y > tray.source.bottom());
}

#[test]
fn rail_notes_align_to_anchors_without_extending_the_document() {
    let source = "step\n".repeat(30);
    let notes = [
        note(
            1,
            20..21,
            &source,
            "A very long first line that must not displace any neighbors.",
        ),
        note(
            2,
            20..21,
            &source,
            "Another note on the same anchor.\nThis text stays in the editor.",
        ),
        note(3, 55..56, &source, "A separate anchor."),
    ];
    let area = Rect::new(1, 2, 70, 19);
    let mut buf = Buffer::empty(area);
    let mut document = Document::new(&source);
    document.aspect = AspectCache::new(area, Aspect::default());
    let geometry = document.paint(
        area,
        &mut buf,
        PaintState {
            notes: &notes,
            source_top: 0,
            selection: None,
            active: None,
            ledger_top: 0,
        },
    );

    assert_eq!(geometry.source_rows, 31);
    assert_eq!(geometry.note_hit(geometry.ledger.x, area.y), None);
    assert_eq!(geometry.note_hit(geometry.ledger.x, area.y + 4), Some(1));
    assert_eq!(geometry.note_hit(geometry.ledger.x, area.y + 5), Some(2));
    assert_eq!(geometry.note_hit(geometry.ledger.x, area.y + 6), None);
    assert_eq!(geometry.note_hit(geometry.ledger.x, area.y + 11), Some(3));
    assert_eq!(geometry.note_row(3), Some(2));
}

#[test]
fn source_tokens_for_rendered_list_code_and_entities_survive_a_view_switch() {
    let source = "# _Plan_\n\n- [x] Use `foo` &amp; **foo**\n\n```sh\nfoo\n```\n";
    let mut doc = Document::new(source);
    let all = 0..source.len();
    assert_eq!(
        doc.quote(all.clone(), source),
        "Plan\n\n• ☑ Use foo & foo\n\nfoo\n"
    );
    let amp = source.find("&amp;").unwrap();
    assert_eq!(doc.adjacent(amp, true), Some(amp..amp + 5));
    assert_eq!(doc.quote(amp..amp + 5, "&amp;"), "&");
    doc.toggle_presentation(source, 0);
    assert_eq!(doc.quote(all, source), source);
}
