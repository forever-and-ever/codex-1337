//! The writer owns placements, not the UI. A frame the mailbox supersedes
//! cannot upload, move or retire anything on the physical terminal.
use super::CELL_WIDTH;
use super::Picture;
use ratatui::layout::Rect;
use std::io;
use std::io::Write;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Placement {
    picture: Arc<Picture>,
    area: Rect,
    first: u16,
}

impl Placement {
    pub(crate) fn row(
        placements: &mut Vec<Self>,
        picture: &Arc<Picture>,
        offset: u16,
        x: u16,
        y: u16,
    ) {
        if let Some(last) = placements.last_mut()
            && Arc::ptr_eq(&last.picture, picture)
            && last.area.bottom() == y
            && last.first + last.area.height == offset
        {
            last.area.height += 1;
            return;
        }
        placements.push(Self {
            picture: Arc::clone(picture),
            area: Rect::new(x, y, picture.columns, 1),
            first: offset,
        });
    }

    pub(crate) fn unobstructed(&self, screen: &ratatui::buffer::Buffer) -> bool {
        self.area.intersection(screen.area) == self.area
            && self
                .area
                .positions()
                .all(|point| screen[point].symbol() == " ")
    }

    fn put(&self, out: &mut impl Write, id: u32, upload: bool) -> io::Result<()> {
        let Self {
            picture,
            area,
            first,
        } = self;
        let rows = area.height;
        let columns = area.width;
        let top = area.top() + 1;
        let left = area.left() + 1;
        write!(out, "\x1b7\x1b[{top};{left}H\x1b_G")?;
        let action = if upload { "T,t=d,f=100" } else { "p" };
        write!(out, "a={action},i={id},q=2,C=1,c={columns},r={rows}")?;
        if *first != 0 || rows != picture.rows {
            let y = u32::from(*first) * picture.cell_height;
            let h = u32::from(rows) * picture.cell_height;
            let w = u32::from(columns) * CELL_WIDTH;
            write!(out, ",x=0,y={y},w={w},h={h}")?;
        }
        if upload {
            let mut chunks = picture.png.as_bytes().chunks(4096).peekable();
            while let Some(chunk) = chunks.next() {
                let more = chunks.peek().is_some();
                write!(out, ",m={};", u8::from(more))?;
                out.write_all(chunk)?;
                if more {
                    out.write_all(b"\x1b\\\x1b_Gq=2")?;
                }
            }
        } else {
            out.write_all(b";")?;
        }
        out.write_all(b"\x1b\\\x1b8")
    }
}

#[derive(Default)]
pub(crate) struct Gallery {
    shown: Vec<(u32, Placement)>,
    next: u32,
}

impl Gallery {
    pub(crate) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        for (id, _) in self.shown.drain(..) {
            write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\")?;
        }
        Ok(())
    }

    pub(crate) fn present(
        &mut self,
        out: &mut impl Write,
        placements: Vec<Placement>,
        invalidated: bool,
    ) -> io::Result<()> {
        if invalidated || placements.is_empty() {
            self.clear(out)?;
        }
        if self.shown.len() == placements.len()
            && self.shown.iter().zip(&placements).all(|((_, old), new)| {
                Arc::ptr_eq(&old.picture, &new.picture)
                    && old.area == new.area
                    && old.first == new.first
            })
        {
            return Ok(());
        }

        let mut next = Vec::with_capacity(placements.len());
        for placement in placements {
            let prior = self
                .shown
                .iter()
                .position(|(_, old)| old.picture == placement.picture);
            let id = if let Some(index) = prior {
                let (id, old) = self.shown.swap_remove(index);
                if old.area != placement.area || old.first != placement.first {
                    write!(out, "\x1b_Ga=d,d=i,i={id},q=2;\x1b\\")?;
                    placement.put(out, id, false)?;
                }
                id
            } else {
                self.next = self.next.wrapping_add(1).max(0xc100);
                placement.put(out, self.next, true)?;
                self.next
            };
            next.push((id, placement));
        }
        self.clear(out)?;
        self.shown = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_slice_moves_without_retransmission_then_retires() -> io::Result<()> {
        let mut gallery = Gallery::default();
        let mut paint = |first: u16, rows: u16| -> io::Result<String> {
            // A freshly prepared layout may have identical pixels but a new Arc.
            let picture = Arc::new(Picture {
                png: "AAAA".repeat(1025),
                columns: 40,
                rows: 6,
                cell_height: 19,
            });
            let mut placements = Vec::new();
            for row in 0..rows {
                Placement::row(&mut placements, &picture, first + row, 12, 3 + row);
            }
            let mut out = Vec::new();
            gallery.present(&mut out, placements, false)?;
            Ok(String::from_utf8(out).expect("ASCII graphics commands"))
        };
        let upload = paint(0, 6)?;
        assert_eq!(upload.matches("a=T,").count(), 1);
        assert!(upload.contains("m=1;") && upload.contains("m=0;AAAA\x1b\\"));
        assert_eq!(paint(0, 6)?, "");
        let crop = paint(2, 4)?;
        assert!(crop.contains("a=d,d=i,") && crop.contains("a=p,"));
        assert!(crop.contains("c=40,r=4,x=0,y=38,w=320,h=76;"));
        assert!(!crop.contains("AAAA"));
        assert!(paint(0, 0)?.contains("a=d,d=I,"));
        assert_eq!(paint(0, 0)?, "");
        Ok(())
    }
}
