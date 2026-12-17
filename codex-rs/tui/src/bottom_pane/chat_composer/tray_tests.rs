use super::super::*;
use chrono::Local;
use chrono::TimeZone;
use tokio::sync::mpsc::unbounded_channel;

fn rows(
    composer: &ChatComposer,
    width: u16,
    weekly_reset: bool,
    reserve: u8,
    alarms: &[codex_app_server_protocol::AlarmSummary],
) -> String {
    let options = composer.resolve_render_options(ComposerRenderOptions {
        tray: ComposerTray {
            weekly_reset,
            weekly_reserve_percent: std::num::NonZeroU8::new(reserve),
            alarms,
            ..Default::default()
        },
        ..Default::default()
    });
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        width,
        composer.desired_height_with_options(width, options),
    );
    let mut buffer = Buffer::empty(area);
    composer.render_with_options(area, &mut buffer, /*mask_char*/ None, options);
    buffer
        .content
        .chunks(usize::from(width))
        .map(|row| {
            let line = row
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>();
            line.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn tray_keeps_indicators_clear_of_the_draft() {
    let (tx, _rx) = unbounded_channel();
    let mut composer = ChatComposer::new(
        /*has_input_focus*/ true,
        AppEventSender::new(tx),
        /*enhanced_keys_supported*/ false,
        "Ask Codex".into(),
        /*disable_paste_burst*/ true,
    );
    composer.set_text_content("keep this draft".into(), Vec::new(), Vec::new());
    let ends_at = Local
        .with_ymd_and_hms(
            /*year*/ 2026, /*month*/ 10, /*day*/ 9, /*hour*/ 3,
            /*min*/ 12, /*sec*/ 0,
        )
        .unwrap()
        .timestamp();
    let alarms = [
        codex_app_server_protocol::AlarmSummary {
            id: "wake".into(),
            armed_at: 0,
            note: "Wake up".into(),
            condition: codex_app_server_protocol::AlarmCondition::Clock { at: ends_at * 1000 },
        },
        codex_app_server_protocol::AlarmSummary {
            id: "watch".into(),
            armed_at: 0,
            note: "Check tests".into(),
            condition: codex_app_server_protocol::AlarmCondition::Watch {
                session_id: 27,
                command: "just test".into(),
                pattern: None,
                deadline: None,
            },
        },
    ];
    insta::assert_snapshot!(format!(
        "{}\n---\n{}\n---\n{}",
        rows(&composer, /*width*/ 48, true, /*reserve*/ 0, &[]),
        rows(
            &composer, /*width*/ 68, true, /*reserve*/ 10, &alarms
        ),
        rows(
            &composer,
            /*width*/ 48,
            false,
            /*reserve*/ 100,
            &alarms[1..]
        )
    ));
}
