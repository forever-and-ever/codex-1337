use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;

/// The caller holds the exclusive history lock through rollback and trimming.
pub(super) fn write_line(file: &mut File, line: &[u8]) -> io::Result<()> {
    let start = file.metadata()?.len();
    // An interrupted process may have left a partial record. Preserve it for
    // recovery, but never let it swallow the next prompt.
    let mut last = *b"\n";
    if start > 0 {
        file.seek(SeekFrom::Start(start - 1))?;
        file.read_exact(&mut last)?;
    }
    let separator: &[u8] = if last == *b"\n" { b"" } else { b"\n" };
    let result = file
        .write_all(separator)
        .and_then(|()| file.write_all(line))
        .and_then(|()| file.flush());
    if let Err(error) = result {
        file.set_len(start).map_err(|rollback| {
            io::Error::new(
                error.kind(),
                format!(
                    "history append failed: {error}; rollback to {start} bytes failed: {rollback}"
                ),
            )
        })?;
        return Err(error);
    }
    Ok(())
}
