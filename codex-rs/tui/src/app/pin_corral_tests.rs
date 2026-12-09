use std::io;

use ratatui::style::Color;

use super::Pin;
use super::PinCorral;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::effective_stdout_color_level;
use crate::terminal_palette::rgb_color;
use crate::terminal_palette::with_test_default_colors;
use crate::warpaint::Figure;
use crate::warpaint::Ground;
use crate::warpaint::bind_frame;
use crate::warpaint::ground_rgb;
use crate::warpaint::rgb;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

#[test]
fn pin_corral_keeps_complete_cards_across_the_rail_breakpoint() -> io::Result<()> {
    let mut corral = PinCorral::default();
    let deck = Rect::new(5, 3, 111, 12);
    let mut deck_frame = Buffer::empty(deck);
    assert_eq!(corral.paint(deck, &mut deck_frame), (deck, None));
    assert_eq!(deck_frame, Buffer::empty(deck));

    let emoji = "👩‍💻";
    corral.replace(&[
        Pin {
            key: "tall".into(),
            text: "first\nsecond\nthird\nfourth".into(),
        },
        Pin {
            key: "short".into(),
            text: format!("{}{emoji}Z", "a".repeat(29)),
        },
    ]);
    let (transcript, overflow) = corral.paint(deck, &mut deck_frame);
    assert_eq!(transcript, Rect::new(5, 6, 111, 9));
    assert_eq!(overflow, Some(Rect::new(40, 3, 7, 1)));
    assert_eq!(deck_frame[(35, 4)].symbol(), emoji);
    assert_eq!(deck_frame[(37, 4)].symbol(), "Z");

    let rail = Rect { width: 112, ..deck };
    let mut rail_frame = Buffer::empty(rail);
    assert_eq!(
        corral.paint(rail, &mut rail_frame),
        (Rect { width: 80, ..rail }, None)
    );
    assert_eq!(rail_frame[(85, 3)].symbol(), "┌");
    assert_eq!(rail_frame[(86, 4)].symbol(), "f");
    assert_eq!(rail_frame[(86, 12)].symbol(), emoji);
    assert_eq!(rail_frame[(88, 12)].symbol(), "Z");

    let shallow = Rect { height: 7, ..rail };
    let mut shallow_frame = Buffer::empty(shallow);
    assert_eq!(
        corral.paint(rail, &mut shallow_frame),
        (
            Rect {
                width: 80,
                ..shallow
            },
            Some(Rect::new(85, 9, 7, 1))
        )
    );
    assert_eq!(shallow_frame[(85, 8)].symbol(), "└");
    assert_eq!(shallow_frame[(85, 9)].symbol(), "+");

    let mut truecolor = rail_frame.clone();
    with_test_default_colors(None, || bind_frame(&mut truecolor, &mut io::sink()))?;
    let corner = &truecolor[(85, 3)];
    assert_eq!(corner.bg, rgb_color(ground_rgb(Ground::Dais)));
    assert_eq!(Some(corner.fg), rgb(Figure::Ink.color()).map(rgb_color));

    if matches!(
        effective_stdout_color_level(),
        StdoutColorLevel::Unknown | StdoutColorLevel::Ansi16
    ) {
        bind_frame(&mut rail_frame, &mut io::sink())?;
        let corner = &rail_frame[(85, 3)];
        // Both colors inherit the terminal defaults (light or dark); the outline survives.
        assert_eq!(
            (corner.symbol(), corner.fg, corner.bg),
            ("┌", Color::Reset, Color::Reset)
        );
        assert_eq!(rail_frame[(86, 12)].symbol(), emoji);
    }
    // Wrapping changes screen coordinates, never the link or the cells it covers.
    let url = "https://example.org/report?run=42";
    corral.replace(&[Pin {
        key: "report".into(),
        text: format!("**READY** [界界界]({url})"),
    }]);
    let tiny = Rect::new(3, 2, 8, 18);
    let mut buf = Buffer::empty(tiny);
    corral.paint(tiny, &mut buf);
    let link = |x, y| super::super::link_hover::painted_web_link(&buf, (x, y).into());
    assert_eq!(link(4, 3), None);
    assert!(
        buf[(4, 3)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    assert_eq!(link(5, 4).as_deref(), Some(url));
    assert_eq!(link(9, 4).as_deref(), Some(url));
    assert_eq!(link(10, 4), None);
    let inert = super::pin_body("[local](file:///etc/hosts) [code](javascript:alert(1))");
    assert_eq!(inert[0].hyperlinks.as_slice(), &[]);
    Ok(())
}
