use std::ops::Range;

use codex_protocol::user_input::TextElement;

#[derive(Debug, Default)]
pub(super) struct PasteSpans(Vec<Range<usize>>);

impl PasteSpans {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn mark(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.0.push(range);
        }
    }

    pub(super) fn elements(&self) -> impl Iterator<Item = TextElement> + '_ {
        self.0
            .iter()
            .map(|range| TextElement::verbatim(range.clone().into()))
    }

    pub(super) fn edit(&mut self, replaced: Range<usize>, inserted: usize) {
        let remap = |offset| replaced.start + inserted + (offset - replaced.end);
        let mut split_suffix = None;
        self.0.retain_mut(|past| {
            if past.end <= replaced.start {
                return true;
            }
            let after = past.start.max(replaced.end)..past.end;
            let after = (!after.is_empty()).then(|| remap(after.start)..remap(after.end));
            if past.start < replaced.start {
                past.end = replaced.start;
                split_suffix = after;
                true
            } else if let Some(after) = after {
                *past = after;
                true
            } else {
                false
            }
        });
        self.0.extend(split_suffix);
    }
}
