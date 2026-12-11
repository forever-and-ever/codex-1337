#[cfg(feature = "use-dev-tty")]
pub(crate) mod tty;

#[cfg(not(feature = "use-dev-tty"))]
pub(crate) mod mio;

#[cfg(feature = "use-dev-tty")]
pub(crate) use self::tty::UnixInternalEventSource;

#[cfg(not(feature = "use-dev-tty"))]
pub(crate) use self::mio::UnixInternalEventSource;

fn unread_bytes(tty: &crate::terminal::sys::file_descriptor::FileDesc<'_>) -> std::io::Result<u64> {
    // SAFETY: the source owns this descriptor for the lifetime of the borrow.
    let fd = unsafe { rustix::fd::BorrowedFd::borrow_raw(tty.raw_fd()) };
    Ok(rustix::io::ioctl_fionread(fd)?)
}

#[derive(Debug, Clone, Copy)]
enum DiscardedSequence {
    PasteStart(usize),
    PasteBody(usize),
    OscBody,
    OscEscape,
    Csi,
    X10Mouse(usize),
    Ss3,
}

const SGR_MOUSE: &[u8] = b"\x1b[<";

// xterm.js can report ESC [ < 16 ; NaN ; NaN m when a link opens and
// detaches the terminal during mouseup. CSI would normally end at the first
// 'N'. Extend the frame only while it still looks like an SGR mouse report.
fn advance_sgr_mouse(
    buffer: &mut Vec<u8>,
    discarded: &mut Option<DiscardedSequence>,
    byte: u8,
) -> bool {
    // A discarded ESC [ could still have been the start of bracketed paste.
    if byte == b'<' && matches!(discarded, Some(DiscardedSequence::PasteStart(2))) {
        buffer.extend_from_slice(SGR_MOUSE);
        *discarded = Some(DiscardedSequence::Csi);
        return true;
    }
    if (discarded.is_none() && byte != b'N') || !buffer.starts_with(SGR_MOUSE) {
        return false;
    }

    buffer.push(byte);
    if crate::event::sys::unix::parse::matches_sgr_parameters(&buffer[SGR_MOUSE.len()..], false) {
        *discarded = Some(DiscardedSequence::Csi);
        return true;
    }
    buffer.pop();
    if discarded.is_some() {
        let params = &buffer[SGR_MOUSE.len()..];
        let terminator = matches!(byte, b'M' | b'm')
            && crate::event::sys::unix::parse::matches_sgr_parameters(params, true);
        if params.contains(&b'N') && !terminator {
            // Process the interrupting byte as fresh input.
            *discarded = None;
        }
        buffer.clear();
    }
    false
}
