//! Copy and painting regressions over the shared source-backed text layout.

use super::TextLayout;
use super::gutter;
use crate::history_cell::activity_parts::FoldState;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::adaptive_wrap_hyperlink_lines;
use crate::terminal_hyperlinks::prefix_hyperlink_lines;
use crate::text_selection::SelectionUnit;
use crate::wrapping::RtOptions;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Stylize;
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;

#[test]
fn token_gutter_rounding_color_and_reflow_preserve_source() {
    use crate::transcript_geometry::GUTTER_COLUMNS;
    use crate::transcript_geometry::TOKEN_COLUMN;
    use crate::transcript_geometry::TOKEN_COLUMNS;

    crate::terminal_palette::with_test_default_colors(
        crate::terminal_probe::DefaultColors {
            fg: (220, 220, 220),
            bg: (0, 0, 0),
        },
        || {
            let colors =
                [0, 301, 1_001, 3_001, 10_001].map(|tokens| gutter::token_span(tokens).style.fg);
            for (tokens, expected, tier) in [
                (0, "    0", 0),
                (300, "  300", 0),
                (301, "  301", 1),
                (1_000, " 1000", 1),
                (1_001, " 1001", 2),
                (3_000, " 3000", 2),
                (3_001, " 3001", 3),
                (10_000, "10000", 3),
                (10_001, "10001", 4),
                (99_999, "99999", 4),
                (100_000, " 100K", 4),
                (123_456, " 123K", 4),
                (999_499, " 999K", 4),
                (999_500, "1.00M", 4),
                (1_234_567, "1.23M", 4),
                (12_345_678, "12.3M", 4),
                (123_456_789, " 123M", 4),
                (1_000_000_000, "1.00G", 4),
                (1_000_000_000_000, "1.00T", 4),
                (1_000_000_000_000_000, "1.00P", 4),
                (u64::MAX, "18.4E", 4),
            ] {
                let span = gutter::token_span(tokens);
                assert_eq!(
                    (span.content.as_ref(), span.style.fg),
                    (expected, colors[tier])
                );
                assert_eq!(span.width(), usize::from(TOKEN_COLUMNS));
            }
            assert_eq!(
                colors
                    .iter()
                    .copied()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                5
            );
            let source = "• Ran a command whose body wraps over several continuation rows";
            for tokens in [None, Some(0), Some(999_500)] {
                let layout = TextLayout::new(
                    crate::transcript_geometry::rich_lines(vec![
                        Line::from(source).bold().dim().into(),
                    ]),
                    /*width*/ 80,
                )
                .with_header_tokens(tokens, crate::transcript_geometry::TokenSeat::Gutter)
                .with_leading_separator();
                for width in [80, 40, 10] {
                    let layout = layout.rewrap(width).with_leading_spacer();
                    assert_eq!(layout.text(), source);
                    let area = Rect::new(/*x*/ 0, /*y*/ 0, width, /*height*/ 12);
                    let mut buffer = Buffer::empty(area);
                    layout.render(area, &mut buffer, /*start_row*/ 0);
                    let rendered = crate::transcript_view::tests::text(&buffer);
                    if width >= TOKEN_COLUMN + TOKEN_COLUMNS {
                        let expected = tokens.map_or("     ".to_owned(), |count| {
                            gutter::token_span(count).content.into_owned()
                        });
                        assert_eq!(
                            (TOKEN_COLUMN..TOKEN_COLUMN + TOKEN_COLUMNS)
                                .map(|x| buffer[(x, 2)].symbol())
                                .collect::<String>(),
                            expected
                        );
                        assert_eq!(buffer[(GUTTER_COLUMNS, 2)].fg, Color::Reset);
                        if tokens.is_some() {
                            assert_eq!(buffer[(TOKEN_COLUMN, 2)].modifier, Modifier::empty());
                        }
                        assert_eq!(
                            rendered.matches("1.00M").count(),
                            usize::from(tokens == Some(999_500))
                        );
                        for row in 3..area.height {
                            assert_eq!(
                                (TOKEN_COLUMN..TOKEN_COLUMN + TOKEN_COLUMNS)
                                    .map(|x| buffer[(x, row)].symbol())
                                    .collect::<String>(),
                                "     "
                            );
                        }
                        for (row_index, row) in layout.rows.iter().enumerate() {
                            for (offset, _) in source[row.source.clone()]
                                .grapheme_indices(/*is_extended*/ true)
                            {
                                let offset = offset + row.source.start;
                                assert_eq!(
                                    layout.position_at(row_index, layout.column_for_offset(offset)),
                                    offset
                                );
                            }
                        }
                    } else {
                        assert!(!rendered.contains("1.00M") && !rendered.contains("1.00"));
                    }
                }
            }
        },
    );
}

#[test]
fn copying_wrapped_text_preserves_only_hard_newlines() {
    let layout = TextLayout::new(
        vec!["alpha beta gamma".into(), "  next line".into()],
        /*width*/ 10,
    );
    assert_eq!(layout.text(), "alpha beta gamma\n  next line");
    assert_eq!(
        (
            layout.position_at(/*row*/ 1, /*column*/ 0),
            layout.row_for_offset(/*offset*/ 11)
        ),
        (11, 1),
    );
    assert_eq!(
        &layout.text()[SelectionUnit::Line.range(layout.text(), /*offset*/ 12)],
        "alpha beta gamma\n"
    );

    // A commit tick can divide one logical code line across several history cells.
    let mut stream = crate::streaming::controller::StreamController::new(
        Some(7),
        std::path::Path::new("/"),
        crate::history_cell::HistoryRenderMode::Rich,
    );
    stream.push("```text\nalpha   beta\n\n界界界界界\nnext\n```\n");
    let mut cells: Vec<std::sync::Arc<dyn crate::history_cell::HistoryCell>> = Vec::new();
    while let Some(cell) = stream.on_commit_tick_batch(/*max_lines*/ 1).0 {
        cells.push(cell.into());
    }
    let expected = TextLayout::new(
        cells
            .iter()
            .flat_map(|cell| cell.transcript_hyperlink_lines(/*width*/ 9))
            .collect(),
        /*width*/ 9,
    );
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        /*width*/ crate::transcript_geometry::GUTTER_COLUMNS + 5,
        /*height*/ 64,
    );
    let mut view = crate::transcript_view::TranscriptView::default();
    view.render(area, &mut Buffer::empty(area), &cells);
    view.begin_selection(
        &cells,
        /*column*/ crate::transcript_geometry::GUTTER_COLUMNS - 2,
        /*row*/ 0,
        /*clicks*/ 1,
    );
    view.extend_selection(
        /*column*/ crate::transcript_geometry::GUTTER_COLUMNS + 4,
        /*row*/ 63,
    );
    assert_eq!(view.selected_text(&cells).as_deref(), Some(expected.text()));
}

#[test]
fn scrolled_plaintext_selection_matches_painted_tab_and_word_boundaries() {
    let layout = TextLayout::new(
        vec![
            "hidden".into(),
            "  A\tBCD".into(),
            "These few words will unfortunately not wrap nicely.".into(),
        ],
        /*width*/ 15,
    );
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 15, /*height*/ 3,
    );
    let mut buffer = Buffer::empty(area);
    layout.render(area, &mut buffer, /*start_row*/ 1);
    assert_eq!(buffer[(8, 0)].symbol(), "B");
    assert_eq!(buffer[(0, 2)].symbol(), "w");

    let visible = layout.visible_plaintext(/*start*/ 1, area.height);
    let start = visible.position_at(/*row*/ 0, /*column*/ 2);
    let end = visible.position_at(/*row*/ 2, /*column*/ 4);
    assert_eq!(&visible.text()[start..end], "A\tBCD\nThese few words will");
    assert_eq!(visible.text(), "  A\tBCD\nThese few words will");
}

#[test]
fn hit_testing_uses_graphemes_and_does_not_select_padding() {
    let layout = TextLayout::new(vec!["a界e\u{301}👩‍💻".into()], /*width*/ 12);
    assert_eq!(
        (0..12)
            .map(|column| layout.position_at(/*row*/ 0, column))
            .collect::<Vec<_>>(),
        vec![0, 1, 1, 4, 7, 7, 18, 18, 18, 18, 18, 18],
    );
    assert_eq!(
        &layout.text()[SelectionUnit::Word.range(layout.text(), /*offset*/ 4)],
        "e\u{301}"
    );
}

#[test]
fn visible_rows_preserve_styles_and_wrapped_hyperlinks() {
    let mut line = HyperlinkLine::new(Line::from("read ".green()));
    line.push_span("documentation".cyan(), Some("https://example.com/docs"));
    let layout = TextLayout::new(vec![line], /*width*/ 8);
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 8, /*height*/ 2,
    );
    let mut buffer = Buffer::empty(area);
    layout.render(area, &mut buffer, /*start_row*/ 1);
    assert_eq!(buffer[(0, 0)].fg, Color::Cyan);
    assert_eq!(
        buffer[(0, 0)].symbol(),
        "\x1b]8;;https://example.com/docs\x07d\x1b]8;;\x07",
    );
    assert_eq!(layout.position_at(/*row*/ 1, /*column*/ 0), 5);
}

#[test]
fn selection_highlights_wide_graphemes_without_trailing_padding() {
    let layout = TextLayout::new(vec!["a界b".into()], /*width*/ 8);
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 8, /*height*/ 1,
    );
    let mut buffer = Buffer::empty(area);
    layout.render(area, &mut buffer, /*start_row*/ 0);
    layout.highlight(1..4, area, &mut buffer, /*start_row*/ 0);
    assert_eq!(
        (0..8)
            .map(|column| buffer[(column, 0)].modifier.contains(Modifier::REVERSED))
            .collect::<Vec<_>>(),
        vec![false, true, true, false, false, false, false, false],
    );
}

#[test]
fn selected_newlines_respect_wrapping_and_synthetic_rows() {
    for (width, expected) in [(8, vec![(6, 5)]), (4, vec![])] {
        let layout = TextLayout::new(
            vec!["".into(), "alpha beta  ".into(), "".into(), "界".into()],
            width,
        )
        .with_disclosure_control_at("details".into(), /*source_offset*/ 0)
        .with_leading_separator();
        let area = Rect::new(/*x*/ 2, /*y*/ 1, width, /*height*/ 9);
        let mut buffer = Buffer::empty(area);
        layout.render(area, &mut buffer, /*start_row*/ 0);
        for range in [0..1, 13..15] {
            layout.highlight_selection(
                range,
                /*next*/ None,
                area,
                &mut buffer,
                /*start_row*/ 0,
            );
        }
        assert_eq!(
            (area.top()..area.bottom())
                .flat_map(|y| (area.left()..area.right()).map(move |x| (x, y)))
                .filter(|&(x, y)| buffer[(x, y)].modifier.contains(Modifier::REVERSED))
                .collect::<Vec<_>>(),
            expected,
        );
    }
}

#[test]
fn offsets_can_reach_rows_after_u16_limit() {
    let layout = TextLayout::new(vec!["x".repeat(/*n*/ 65_538).into()], /*width*/ 1);
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 1, /*height*/ 1,
    );
    let mut buffer = Buffer::empty(area);
    layout.render(area, &mut buffer, /*start_row*/ 65_537);
    assert_eq!(
        (
            layout.row_count(),
            layout.row_for_offset(/*offset*/ 65_537),
            layout.position_at(/*row*/ 65_537, /*column*/ 0),
            buffer[(0, 0)].symbol(),
        ),
        (65_538, 65_537, 65_537, "x"),
    );
}

#[test]
fn aligned_text_excludes_synthetic_leading_columns() {
    let mut line = HyperlinkLine::new(Line::default().right_aligned());
    line.push_span("wide".into(), Some("https://example.com"));
    let layout = TextLayout::new(vec![line], /*width*/ 8);
    assert_eq!(layout.raw_link_at(/*row*/ 0, /*column*/ 3), None);
    assert_eq!(
        layout
            .raw_link_at(/*row*/ 0, /*column*/ 4)
            .and_then(crate::terminal_hyperlinks::TerminalHyperlink::terminal_destination)
            .as_deref(),
        Some("https://example.com")
    );
    assert_eq!(
        (0..8)
            .map(|column| layout.position_at(/*row*/ 0, column))
            .collect::<Vec<_>>(),
        vec![0, 0, 0, 0, 0, 1, 2, 3],
    );
}

#[test]
fn empty_logical_lines_keep_their_hard_breaks() {
    let layout = TextLayout::new(vec!["".into(), "text".into(), "".into()], /*width*/ 10);
    assert_eq!(
        (
            layout.text(),
            layout.row_count(),
            SelectionUnit::Line.range(layout.text(), /*offset*/ 0),
            SelectionUnit::Line.range(layout.text(), /*offset*/ 5)
        ),
        ("\ntext\n", 3, 0..1, 1..6),
    );
}

#[test]
fn source_provenance_preserves_spaces_and_excludes_gutters() {
    let source = "alpha   beta gamma";
    let lines = adaptive_wrap_hyperlink_lines(&[source.into()], RtOptions::new(/*width*/ 10));
    let lines = prefix_hyperlink_lines(lines, "› ".bold(), "  ".into());
    let layout = TextLayout::new(lines, /*width*/ 12);
    assert_eq!(layout.text(), source);
    assert_eq!(layout.position_at(/*row*/ 0, /*column*/ 0), 0);
    assert_eq!(layout.position_at(/*row*/ 0, /*column*/ 2), 0);
    assert_eq!(layout.column_for_offset(/*offset*/ 0), 2);
    let layout = layout.with_fold_header(super::HeaderRows {
        lines: vec![
            super::HeaderRows::label(Line::from("12:34 界 Command [Raw] [Fmt]  123"), 6..16),
            super::HeaderRows::label(Line::from("[in] [out]"), 0..0),
        ],
        fold: None,
        bullet_site: None,
        controls: vec![
            super::HeaderControl {
                row: 0,
                columns: 17..22,
                target: crate::history_cell::activity_parts::FoldTarget::OutputMode(
                    crate::history_cell::output_provenance::OutputMode::Raw,
                ),
            },
            super::HeaderControl {
                row: 0,
                columns: 23..28,
                target: crate::history_cell::activity_parts::FoldTarget::OutputMode(
                    crate::history_cell::output_provenance::OutputMode::Fmt,
                ),
            },
        ],
    });
    let expected = format!("界 Command\n{source}");
    // Paint-only liveness survives header insertion, spacers and reflow without becoming source.
    let label = "Code Mode (α)";
    let label_width = unicode_width::UnicodeWidthStr::width(label);
    let title_column = usize::from(crate::transcript_geometry::TITLE_COLUMN);
    let triangle = crate::transcript_geometry::CONTROL_COLUMN + 1;
    let target = crate::history_cell::activity_parts::FoldTarget::Part("feed:code".into());
    let nested_mark = u16::try_from(label_width + 1).unwrap();
    let live = Some(crate::motion::MotionMode::Animated);
    for (width, unfolded, motion) in [
        (40, None, live),
        (20, Some(false), live),
        (40, Some(true), live),
        (40, Some(false), None),
    ] {
        let header = super::HeaderRows {
            lines: vec![super::HeaderRows::label(
                Line::from(format!("{}{label}", " ".repeat(title_column))),
                title_column..title_column + label_width,
            )],
            fold: unfolded.map(|unfolded| (target.clone(), unfolded)),
            controls: Vec::new(),
            bullet_site: None,
        }
        .with_gutter_bullet(motion);
        let layout = TextLayout::with_invocation_rows(
            vec![super::HeaderRows::label(Line::from(label), 0..label_width)],
            40,
            Vec::new(),
        )
        .with_bullet_site(super::BulletSite {
            row: 0,
            column: nested_mark,
            motion: crate::motion::MotionMode::Animated,
        })
        .with_fold_header(header)
        .with_leading_separator()
        .rewrap(width);
        let area = ratatui::layout::Rect::new(0, 0, width, 6);
        let mut buffer = ratatui::buffer::Buffer::empty(area);
        layout.render(area, &mut buffer, 0);
        let glyph = if motion.is_some() {
            "•"
        } else {
            crate::render::disclosure::glyph(unfolded.unwrap_or(false)).trim()
        };
        assert_eq!(buffer[(triangle, 1)].symbol(), glyph);
        assert_eq!(buffer[(triangle + 1, 1)].symbol(), " ");
        assert_eq!(
            layout.fold_at(1, triangle),
            unfolded.map(|_| target.clone())
        );
        assert_eq!(layout.has_animated_bullet(1), motion.is_some());
        assert_eq!(buffer[(nested_mark, 2)].symbol(), "•");
        assert!(layout.has_animated_bullet(2));
        assert_eq!(layout.text(), format!("{label}\n{label}"));
        let mut lines = Vec::new();
        layout.copy_lines(
            0..layout.text().len(),
            "",
            /*cell_ranges*/ &[],
            &mut lines,
        );
        assert_eq!(
            crate::markdown_copy::literal_selection(
                &lines,
                layout.text(),
                /*rectangle_rows*/ None
            ),
            layout.text()
        );
    }
    for width in [12, 48, 12] {
        let resized = layout.rewrap(width);
        assert_eq!(resized.text(), expected);
        let mut lines = Vec::new();
        resized.copy_lines(
            0..resized.text().len(),
            "",
            /*cell_ranges*/ &[],
            &mut lines,
        );
        assert_eq!(
            crate::markdown_copy::literal_selection(
                &lines,
                resized.text(),
                /*rectangle_rows*/ None
            ),
            expected
        );
        assert_eq!(resized.position_at(0, 9), 4);
    }
}

#[test]
fn selected_revision_rewraps_both_directions_with_styles_and_indents() {
    let mut source = HyperlinkLine::new(Line::from("alpha ".green()));
    source.push_span("beta gamma".cyan(), Some("https://example.com"));
    let lines = adaptive_wrap_hyperlink_lines(
        &[source],
        RtOptions::new(/*width*/ 10)
            .initial_indent("› ".into())
            .subsequent_indent("  ".into()),
    );
    let narrow = TextLayout::new(lines, /*width*/ 10);
    let wide = narrow.rewrap(/*width*/ 24);
    let restored = wide.rewrap(/*width*/ 10);
    assert_eq!(
        (
            narrow.text(),
            wide.text(),
            restored.text(),
            wide.row_count()
        ),
        (
            "alpha beta gamma",
            "alpha beta gamma",
            "alpha beta gamma",
            1
        ),
    );
    let narrow_area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 10, /*height*/ 3,
    );
    let mut original_buffer = Buffer::empty(narrow_area);
    let mut restored_buffer = Buffer::empty(narrow_area);
    narrow.render(narrow_area, &mut original_buffer, /*start_row*/ 0);
    restored.render(narrow_area, &mut restored_buffer, /*start_row*/ 0);
    assert_eq!(restored_buffer, original_buffer);
    assert_eq!(
        wide.raw_link_at(/*row*/ 0, /*column*/ 8)
            .and_then(crate::terminal_hyperlinks::TerminalHyperlink::terminal_destination)
            .as_deref(),
        Some("https://example.com")
    );
}

#[test]
fn partial_stream_fragment_does_not_copy_unseen_source_text() {
    let lines =
        adaptive_wrap_hyperlink_lines(&["alpha beta gamma".into()], RtOptions::new(/*width*/ 7));
    let first = TextLayout::new(vec![lines[0].clone()], /*width*/ 7);
    let last = TextLayout::new(vec![lines[2].clone()], /*width*/ 7);
    assert_eq!((first.text(), last.text()), ("alpha", "gamma"));
}

#[test]
fn narrow_wrapping_keeps_joined_emoji_whole() {
    let layout = TextLayout::new(vec!["👩‍💻x".into()], /*width*/ 2);
    assert_eq!(
        (
            layout.row_count(),
            layout.position_at(/*row*/ 1, /*column*/ 0)
        ),
        (2, 11),
    );
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 2, /*height*/ 2,
    );
    let mut buffer = Buffer::empty(area);
    layout.render(area, &mut buffer, /*start_row*/ 0);
    assert_eq!(buffer[(0, 0)].symbol(), "👩‍💻");
}

#[test]
fn fullscreen_markdown_keeps_a_fitting_url_on_one_row() {
    use crate::history_cell::AgentMarkdownCell;
    use crate::history_cell::HistoryCell;
    let cell = AgentMarkdownCell::new(
        "See the documentation at https://example.com/docs/reference.".into(),
        std::path::Path::new("."),
    );
    let layout = TextLayout::new(
        cell.retained_hyperlink_lines(/*width*/ 44, /*detailed*/ false),
        /*width*/ 44,
    );
    let rows = layout
        .rows
        .iter()
        .map(|row| row.line.line.to_string())
        .collect::<Vec<_>>();
    insta::assert_snapshot!(rows.join("\n"), @"
    See the documentation at
    https://example.com/docs/reference.
    ");
}

#[test]
fn source_backed_markdown_copy_preserves_code_indentation() {
    use crate::history_cell::AgentMarkdownCell;
    use crate::history_cell::HistoryCell;
    let cell = AgentMarkdownCell::new(
        "first **paragraph** with words\n\n```rust\n    let value = 12;\n```".into(),
        std::path::Path::new("."),
    );
    let layout = TextLayout::new(
        cell.display_hyperlink_lines(/*width*/ 14),
        /*width*/ 14,
    );
    assert!(layout.text().contains("first paragraph with words"));
    assert!(layout.text().contains("    let value = 12;"));
    assert_eq!(layout.rewrap(/*width*/ 40).text(), layout.text());
}

#[test]
fn repeated_source_prefix_never_becomes_a_synthetic_indent() {
    let source = "x x x x x";
    let wrapped = adaptive_wrap_hyperlink_lines(
        &[HyperlinkLine::from(source)],
        RtOptions::new(/*width*/ 4)
            .initial_indent("x ".into())
            .subsequent_indent("x ".into()),
    );
    let layout = TextLayout::new(wrapped, /*width*/ 4);
    assert_eq!(layout.text(), source);
    assert_eq!(layout.rewrap(/*width*/ 12).text(), source);
}

#[test]
fn command_and_output_copy_preserve_hard_lines_across_resize() {
    use crate::exec_cell::CommandOutput;
    use crate::exec_cell::ExecCall;
    use crate::exec_cell::ExecCell;
    use crate::history_cell::HistoryCell;
    let command = "printf 'alpha beta gamma delta'";
    let output = "  output alpha beta gamma delta\nnext line";
    let cell = ExecCell::new(
        ExecCall {
            rows: Default::default(),
            call_id: "copy-test".into(),
            command: vec!["bash".into(), "-lc".into(), command.into()],
            parsed: Vec::new(),
            output: Some(CommandOutput::new(/*exit_code*/ 0, output.into())),
            source: codex_app_server_protocol::CommandExecutionSource::Agent,
            start_time: None,
            duration: None,
            interaction_input: None,
        },
        /*animations_enabled*/ false,
    );
    let rendered = crate::terminal_palette::with_test_default_colors(
        crate::terminal_probe::DefaultColors {
            fg: (220, 220, 220),
            bg: (20, 20, 20),
        },
        || {
            let parts = cell
                .activity_parts(
                    /*width*/ 32,
                    /*header_reserve*/ 0,
                    &FoldState::new(),
                )
                .unwrap();
            let expanded = cell
                .activity_ids()
                .into_iter()
                .chain(parts.controls.into_iter().map(|control| control.id))
                .collect();
            [
                (
                    "expanded_command_copy",
                    cell.activity_parts(/*width*/ 32, /*header_reserve*/ 0, &expanded)
                        .unwrap()
                        .lines,
                    format!(
                        "• Command\n{command}\n\nStored result · exact capture unavailable\n{output}"
                    ),
                ),
                (
                    "detailed_command_copy",
                    cell.transcript_hyperlink_lines(/*width*/ 32),
                    format!("{command}\n{output}"),
                ),
            ]
        },
    );
    for (name, lines, expected) in rendered {
        let layout = TextLayout::new(lines, /*width*/ 32);
        assert_eq!(layout.text(), expected);
        let narrow = layout.rewrap(/*width*/ 24);
        let wide = narrow.rewrap(/*width*/ 64);
        assert_eq!((narrow.text(), wide.text()), (layout.text(), layout.text()));
        let area = Rect::new(
            /*x*/ 0, /*y*/ 0, /*width*/ 24, /*height*/ 8,
        );
        let mut buffer = Buffer::empty(area);
        narrow.render(area, &mut buffer, /*start_row*/ 0);
        insta::assert_snapshot!(name, format!("{buffer:?}"));
    }
}

#[test]
fn background_stdin_copy_preserves_indentation_and_newlines() {
    use crate::history_cell::HistoryCell;
    use crate::history_cell::UnifiedExecInteractionCell;
    let stdin = "    first long line of input\nnext";
    let cell = UnifiedExecInteractionCell::new(/*command_display*/ None, stdin.into());
    let layout = TextLayout::new(
        cell.transcript_hyperlink_lines(/*width*/ 24),
        /*width*/ 24,
    );
    assert!(layout.text().ends_with(stdin));
    assert_eq!(layout.rewrap(/*width*/ 48).text(), layout.text());
}

#[test]
fn rtl_transcript_reflow_keeps_link_hits_highlights_and_copy_logical() {
    use crate::terminal_hyperlinks::TerminalHyperlink;
    use crate::terminal_hyperlinks::bidi;

    let text = "سَلَام file.rs 123 «بكم»";
    let mut line = HyperlinkLine::from(text);
    // The link crosses a direction change and occupies two separate visual ranges.
    let destination = "https://example.org";
    line.hyperlinks
        .push(TerminalHyperlink::web(2..9, destination.into()));
    let tabbed = "\tשלום עולם";
    let mut lines = prefix_hyperlink_lines(vec![line, tabbed.into()], "• ".dim(), "  ".into());
    bidi::prepare_message(&mut lines);
    bidi::resolve_paragraphs(&mut lines);
    let wide = TextLayout::new(lines, /*width*/ 40);
    let narrow = wide.rewrap(/*width*/ 12);
    let mut snapshots = Vec::new();
    for layout in [&wide, &narrow] {
        assert_eq!(layout.text(), format!("{text}\n{tabbed}"));
        let area = Rect::new(
            /*x*/ 0,
            /*y*/ 0,
            layout.width,
            layout.row_count() as u16,
        );
        let mut buf = Buffer::empty(area);
        layout.render(area, &mut buf, /*start_row*/ 0);
        let range = text.find('ا').unwrap()..text.find('.').unwrap();
        layout.highlight(range.clone(), area, &mut buf, /*start_row*/ 0);
        for (row, line) in layout.rows.iter().enumerate() {
            let mut rendered = String::new();
            for col in 0..area.width {
                let cell = &buf[(col, row as u16)];
                let offset = layout.cursor_position_at(row, col);
                let linked = range.contains(&offset)
                    && col >= 2
                    && usize::from(col) < line.painted_line().width();
                assert_eq!(layout.raw_link_at(row, col).is_some(), linked);
                assert_eq!(cell.modifier.contains(Modifier::REVERSED), linked);
                if linked {
                    assert_eq!(layout.column_for_offset(offset), col);
                    assert!(cell.symbol().contains(destination));
                }
                rendered.push_str(&crate::terminal_hyperlinks::strip_osc8(cell.symbol()));
            }
            snapshots.push(rendered.trim_end().to_string());
        }
    }
    insta::assert_snapshot!(snapshots.join("\n"));
}

#[test]
fn rtl_transcript_preserves_command_boundaries() {
    use crate::terminal_hyperlinks::bidi;
    let paint = |command: &'static str| {
        let mut lines = prefix_hyperlink_lines(vec![command.into()], "".into(), "".into());
        bidi::prepare_message(&mut lines);
        bidi::paint_rows(&mut lines, /*width*/ 80);
        lines[0].line.to_string()
    };
    assert_eq!(
        paint(": שלום https://example.org/?x=1&make"),
        ": םולש https://example.org/?x=1&make"
    );
    for command in [
        "echo SAFE \u{2067}שלום printf PWNED\u{2069}\u{200f}",
        ": \u{070f} שלום printf PWNED",
        ": שלום; echo SAFE; printf PWNED #",
        "שלום; echo SAFE; printf PWNED #",
        "שלום & calc.exe & עולם & ::",
        "שלום $(touch /tmp/PWNED)",
        "שלום https://example.org/?a=1&b=2 #",
        "שלום & https://example.org/#help",
        "שלום https://example.org/$name#help",
        "שלום #145C43 עולם",
    ] {
        assert_eq!(paint(command), command);
    }
    for markdown in [
        "שלום `#145C43 echo` עולם",
        "שלום `a&b` עולם",
        "./نص `#145C43` سلام :",
        "שמש `#145C43`",
        "שש קו`#abc` שש",
        "שש `#abc` \u{5b0}שש",
        "שמש `#145C43` שלום \u{5b0}.",
        "سلام `#145C43` صدى echo",
        "سلام `#145C43` هنا `أمر`",
        "سلام `#145C43` !!",
        "سلام `#145C43` صدى 123 .",
    ] {
        let mut lines = crate::markdown::render_markdown_for_viewport(markdown, /*width*/ 80);
        bidi::prepare_message(&mut lines);
        bidi::paint_rows(&mut lines, /*width*/ 80);
        assert_eq!(lines[0].line.to_string(), markdown.replace('`', ""));
    }
    for (markdown, width, row, expected) in [
        ("שמש `#145C43` עולם", 11, 0, "שמש #145C43"),
        ("שלום `#145C43` שמש", 11, 1, "#145C43 שמש"),
        ("אאאאאאאאאאא: ב `#abc` ש", 11, 1, ": ב #abc ש"),
        ("אבג `#145C43`. שמש", 7, 2, ". שמש"),
        ("אבג `#123456cd` בא", 7, 2, "cd בא"),
    ] {
        let mut lines = crate::markdown::render_markdown_for_viewport(markdown, width);
        bidi::prepare_message(&mut lines);
        bidi::resolve_paragraphs(&mut lines);
        let fragment = TextLayout::new(vec![lines[row].clone()], width);
        assert_eq!(fragment.rows[0].painted_line().line.to_string(), expected);
        bidi::paint_rows(&mut lines, usize::from(width));
        assert_eq!(lines[row].line.to_string(), expected);
    }
}
