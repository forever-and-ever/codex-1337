#![cfg(test)]
//! Exercise retained readiness with real input bytes and no replacement readiness edge.

use std::io::{self, Write};
use std::time::Duration;

use super::tests::source_with_input;
use super::{TTY_BUFFER_SIZE, TTY_TOKEN, WAKE_TOKEN};
use crate::event::source::EventSource;
use crate::event::{Event, InternalEvent, KeyCode};

#[test]
fn wake_preserves_a_cell_reply_without_another_write() {
    for tokens in [[WAKE_TOKEN, TTY_TOKEN], [TTY_TOKEN, WAKE_TOKEN]] {
        let (mut source, mut writer) = source_with_input();
        source.waker.wake().unwrap();
        writer.write_all(b"\x1b[6;20;10tq").unwrap();
        source
            .poll
            .poll(&mut source.events, Some(Duration::from_secs(1)))
            .unwrap();
        assert!(source.events.iter().any(|event| event.token() == TTY_TOKEN));
        assert!(
            source
                .events
                .iter()
                .any(|event| event.token() == WAKE_TOKEN)
        );
        // Consume both orders of the same readiness batch without another write.
        source.pending_events.extend(tokens);
        for token in tokens {
            let result = source.try_read(Some(Duration::ZERO));
            if token == WAKE_TOKEN {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            } else {
                assert_eq!(
                    result.unwrap(),
                    Some(InternalEvent::Event(Event::CellSize(10, 20)))
                );
                assert_eq!(
                    source.try_read(Some(Duration::ZERO)).unwrap(),
                    Some(InternalEvent::Event(Event::Key(KeyCode::Char('q').into())))
                );
            }
        }
        assert_eq!(source.try_read(Some(Duration::ZERO)).unwrap(), None);
    }
}

#[test]
fn retained_readiness_does_not_block_after_another_owner_drains_input() {
    let (mut source, mut writer) = source_with_input();
    writer.write_all(b"q").unwrap();
    source
        .poll
        .poll(&mut source.events, Some(Duration::from_secs(1)))
        .unwrap();
    source
        .pending_events
        .extend(source.events.iter().map(|event| event.token()));
    let mut byte = [0];
    assert_eq!(source.tty_fd.read(&mut byte).unwrap(), 1);
    assert_eq!(byte, *b"q");
    // The socket is blocking. A broken readiness guard must fail without
    // hanging the suite: only a blocked read will consume this watchdog byte.
    let (finished, completion) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if completion.recv_timeout(Duration::from_secs(1))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            writer.write_all(b"x").unwrap();
        }
    });
    let result = source.try_read(Some(Duration::ZERO));
    let _ = finished.send(());
    watchdog.join().unwrap();
    assert_eq!(result.unwrap(), None);
}

#[test]
fn parsed_event_retains_readiness_for_bytes_beyond_the_read_buffer() {
    let (mut source, mut writer) = source_with_input();
    let count = TTY_BUFFER_SIZE + 1;
    writer.write_all(&vec![b'q'; count]).unwrap();
    for _ in 0..count {
        assert_eq!(
            source.try_read(Some(Duration::ZERO)).unwrap(),
            Some(InternalEvent::Event(Event::Key(KeyCode::Char('q').into())))
        );
    }
    assert_eq!(source.try_read(Some(Duration::ZERO)).unwrap(), None);
}
