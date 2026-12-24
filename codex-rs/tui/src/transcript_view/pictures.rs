//! Pictures are attached to visible, retained entries, never parsed from text.
//! Their source and the terminal viewport come from the same prepared revision.
use super::TranscriptView;
use crate::history_cell::GeneratedImageCell;
use crate::history_cell::HistoryCell;
use crate::history_cell::UserHistoryCell;
use crate::history_cell::ViewImageHistoryCell;
use crate::history_cell::invocation::Invocation;
use crate::history_cell::invocation::Source;
use crate::inline_graphics::Placement;
use crate::inline_graphics::Thumbnails;
use codex_protocol::models::ImageReference;

impl Thumbnails {
    pub(super) fn entry(&mut self, cell: &dyn HistoryCell) {
        let any = cell.as_any();
        if let Some(user) = any.downcast_ref::<UserHistoryCell>() {
            for url in &user.remote_image_urls {
                self.data_url(url);
            }
            for path in &user.local_image_paths {
                self.local_file(path);
            }
        } else if let Some(generated) = any.downcast_ref::<GeneratedImageCell>() {
            generated.preview(self);
        } else if let Some(viewed) = any.downcast_ref::<ViewImageHistoryCell>()
            && let Some(path) = viewed.local_path()
        {
            self.local_file(path);
        }
    }

    pub(super) fn invocation(&mut self, call: &Invocation<'_>, output_open: bool) {
        if output_open {
            for image in call.output_images() {
                if let ImageReference::Inline { image_url } = image {
                    self.data_url(image_url);
                }
            }
        }
        if let Source::Cells(members) = &call.source {
            // A standalone generation has its own preview. A captured result
            // can describe the same image; show it only once.
            for cell in members {
                if call.outputs.is_empty()
                    || (cell.as_any().is::<GeneratedImageCell>()
                        && !(output_open && call.output_images().next().is_some()))
                {
                    self.entry(*cell);
                }
            }
        }
    }
}

impl TranscriptView {
    pub(crate) fn place_pictures(&self, pictures: &mut Vec<Placement>) {
        if self.surface.is_none() {
            return;
        }
        for (y, row) in (self.area.top()..self.area.bottom()).zip(&self.visible) {
            if let Some((picture, offset)) = row.layout.picture_at(row.row) {
                Placement::row(
                    pictures,
                    picture,
                    offset,
                    self.area.left() + crate::inline_graphics::INDENT,
                    y,
                );
            }
        }
    }
}
