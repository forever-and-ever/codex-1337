//! Semantic copy navigation over the selection's frozen transcript revision.
//! Targets retain their original payloads and leave surrounding context when revealed.

use super::*;
use crate::clipboard_copy::CopyFormat;
use crate::history_cell::AgentMarkdownCell;
use crate::history_cell::ProposedPlanCell;
use crate::history_cell::UserHistoryCell;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use std::ops::Range;

pub(super) struct CopyMode {
    _guard: Option<Arc<crate::copy_input_guard::CopyInputGuard>>,
    pub(super) response: Option<(EntryKey, Arc<str>)>,
    pub(super) whole: bool,
    pub(super) source: Option<(String, CopyFormat)>,
    pub(super) reference_preview: Option<Result<String, &'static str>>,
    pub(super) label: &'static str,
}

impl TranscriptView {
    pub(crate) fn begin_copy_mode(
        &mut self,
        cells: &[Arc<dyn HistoryCell>],
        guard: Option<Arc<crate::copy_input_guard::CopyInputGuard>>,
    ) -> bool {
        self.jump_to_latest();
        self.hold_position();
        let latest = cells.iter().rposition(is_response);
        self.copy_mode = Some(CopyMode {
            _guard: guard,
            response: latest.and_then(|index| {
                let cell = &cells[index];
                let text = response_copy_source(cell.as_ref())?;
                Some((EntryKey::cell(cell), Arc::from(text)))
            }),
            whole: true,
            source: None,
            reference_preview: None,
            label: "Whole response",
        });
        if !self.select_copy_response(cells) {
            self.move_copy_target(cells, KeyCode::Up);
        }
        if self.selection.is_none() {
            self.jump_to_latest();
        }
        self.copy_mode.is_some()
    }

    pub(crate) fn copy_target_cell(&self) -> Option<&Arc<dyn HistoryCell>> {
        self.copy_mode.as_ref()?;
        let selection = self.selection.as_ref()?;
        let cells = &selection.snapshot.cells;
        let key = selection.start.key;
        if let Some(cell) = cells.get(selection.start.index)
            && EntryKey::cell(cell) == key
        {
            return Some(cell);
        }
        cells.iter().find(|cell| EntryKey::cell(cell) == key)
    }

    pub(crate) fn set_copy_reference_preview(
        &mut self,
        preview: Option<Result<String, &'static str>>,
    ) {
        if let Some(mode) = &mut self.copy_mode {
            mode.reference_preview = preview;
        }
    }

    pub(super) fn handle_copy_mode_key(
        &mut self,
        key: KeyEvent,
        cells: &[Arc<dyn HistoryCell>],
    ) -> Option<ViewAction> {
        self.copy_mode.as_ref()?;
        if key.kind == crossterm::event::KeyEventKind::Press
            && crate::key_hint::plain(KeyCode::Char('r')).is_press(key)
        {
            return Some(ViewAction::CopyReference);
        }
        let code = match crate::key_hint::normalize_key_parts(key.code, key.modifiers) {
            (KeyCode::Char('k'), KeyModifiers::NONE) => KeyCode::Up,
            (KeyCode::Char('j'), KeyModifiers::NONE) => KeyCode::Down,
            (KeyCode::Char('g'), KeyModifiers::NONE) => KeyCode::Home,
            (KeyCode::Char('g'), KeyModifiers::SHIFT) => KeyCode::End,
            _ => key.code,
        };
        match code {
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                self.move_copy_target(cells, code)
            }
            KeyCode::Esc => self.jump_to_latest(),
            KeyCode::Char('a')
                if key.kind == crossterm::event::KeyEventKind::Press
                    && key.modifiers.is_empty() =>
            {
                return Some(
                    self.annotatable_copy_reply()
                        .and_then(|reply| response_copy_source(reply))
                        .map_or(ViewAction::Changed, ViewAction::AnnotateReply),
                );
            }
            _ if key.code == KeyCode::Enter || crate::text_selection::is_copy_key(key) => {
                return Some(ViewAction::CopyAndFollow(
                    self.selected_text(cells).unwrap_or_default(),
                ));
            }
            KeyCode::PageUp | KeyCode::PageDown => return self.handle_scroll_key(key, cells),
            _ => return Some(ViewAction::Changed),
        }
        Some(ViewAction::Changed)
    }

    fn move_copy_target(&mut self, cells: &[Arc<dyn HistoryCell>], direction: KeyCode) {
        let snapshot = self.snapshot_cells();
        let cells = snapshot.as_deref().unwrap_or(cells);
        self.normalize_selection(cells);
        if direction == KeyCode::End && self.select_copy_response(cells) {
            return;
        }
        let Some(mode) = &mut self.copy_mode else {
            return;
        };
        mode.reference_preview = None;
        let label = mode.label;
        let latest = mode.response.as_ref().map(|(key, _)| *key);
        let edge = matches!(direction, KeyCode::Home | KeyCode::End);
        let older = matches!(direction, KeyCode::Up | KeyCode::End);
        if mode.whole && !older && !edge {
            return;
        }
        let current = self
            .selection
            .as_ref()
            .filter(|_| !mode.whole && !edge)
            .map(|s| (s.start.index, s.start.offset..s.end.offset));
        let indices: Box<dyn Iterator<Item = usize>> = if older {
            Box::new((0..current.as_ref().map_or(cells.len(), |(index, _)| index + 1)).rev())
        } else {
            Box::new(current.as_ref().map_or(0, |(index, _)| *index)..cells.len())
        };
        for index in indices {
            let user = cells[index].as_any().downcast_ref::<UserHistoryCell>();
            if user.is_none() && !is_response(&cells[index]) {
                continue;
            }
            let Some(layout) = self.layout(cells, index) else {
                continue;
            };
            let literal = self.mode == crate::history_cell::HistoryRenderMode::Raw
                || user.is_some_and(|user| !user.uses_markdown());
            let mut fenced = Vec::new();
            let mut ranges = if literal {
                // TELOS(fullscreen-only): selectable source begins after the owned feed header.
                let prefix = layout.content_start();
                let ranges = literal_block_ranges(&layout.text()[prefix..], user, &mut fenced)
                    .into_iter()
                    .map(|(range, label, source)| {
                        (range.start + prefix..range.end + prefix, label, source)
                    })
                    .collect();
                for offset in &mut fenced {
                    *offset += prefix;
                }
                ranges
            } else {
                fenced = layout.fenced_offsets();
                layout.copy_block_ranges()
            };
            let user_source = user
                .map(|user| user.message.as_str())
                .filter(|source| !source.is_empty())
                .map(|source| crate::history_cell::sanitize_user_text(source.into()));
            if user.is_some()
                && (!layout.text().trim().is_empty()
                    || user_source
                        .as_ref()
                        .is_some_and(|source| !source.trim().is_empty()))
            {
                ranges.insert(
                    0,
                    (
                        layout.content_start()..layout.text().len(),
                        "User message",
                        user_source.map(std::borrow::Cow::into_owned),
                    ),
                );
            }
            ranges.sort_by_key(|(range, _, _)| (range.start, std::cmp::Reverse(range.end)));
            if let Some(source) = user
                .map(|user| user.message.as_str())
                .or_else(|| cells[index].copy_source())
            {
                let targets = crate::markdown::extract_copy_targets(source);
                let mut codes = targets
                    .iter()
                    .filter_map(|target| match target {
                        crate::markdown::CopyTarget::Code { content, .. } => {
                            Some(Arc::clone(content))
                        }
                        crate::markdown::CopyTarget::Quote(_) => None,
                    })
                    .collect::<Vec<_>>();
                let mut depth = 0;
                let mut quotes = Vec::new();
                for (event, span) in pulldown_cmark::Parser::new(source).into_offset_iter() {
                    match event {
                        pulldown_cmark::Event::Start(pulldown_cmark::Tag::BlockQuote) => {
                            if depth == 0 {
                                let raw = &source[span];
                                quotes.push((raw, crate::markdown_copy::quote_content(raw)));
                            }
                            depth += 1;
                        }
                        pulldown_cmark::Event::End(pulldown_cmark::TagEnd::BlockQuote) => {
                            depth -= 1
                        }
                        _ => {}
                    }
                }
                let normalized = normalized;
                for (range, label, payload) in &mut ranges {
                    if *label == "Code block" && TextLayout::is_fenced_range(&fenced, range) {
                        // Match rendered text, not ordinal position: indented code and
                        // source-preserving tables need not have a fenced counterpart.
                        let displayed = payload.as_deref().unwrap_or(&layout.text()[range.clone()]);
                        if let Some(code) = take_matching_code(&mut codes, displayed) {
                            *payload = Some(code.to_string());
                        }
                    } else if *label == "Blockquote"
                        && let Some(displayed) = payload.as_deref()
                        && let Some(at) = quotes.iter().position(|(_, quote)| {
                            if normalized(quote) == normalized(displayed) {
                                return true;
                            }
                            if user.is_some() {
                                return false;
                            }
                            let visible = quote
                                .split_inclusive('\n')
                                .map(|line| {
                                    crate::git_action_directives::strip_line_directives(line).0
                                })
                                .collect::<String>();
                            normalized(&visible) == normalized(displayed)
                        })
                    {
                        let (raw, quote) = quotes.remove(at);
                        *payload = Some(if user.is_some() {
                            crate::history_cell::sanitize_user_text(raw.into()).into_owned()
                        } else {
                            quote
                                .split_inclusive('\n')
                                .map(|line| {
                                    crate::git_action_directives::strip_line_directives(line).0
                                })
                                .collect()
                        });
                    }
                }
            }
            if is_response(&cells[index]) && latest != Some(EntryKey::cell(&cells[index])) {
                let range = layout.content_start()..layout.text().len();
                if !range.is_empty()
                    && let Some(source) = response_copy_source(cells[index].as_ref())
                {
                    ranges.insert(0, (range, "Response", Some(source)));
                }
            }
            let boundary =
                current
                    .as_ref()
                    .filter(|(at, _)| *at == index)
                    .and_then(|(_, range)| {
                        ranges.iter().position(|(candidate, candidate_label, _)| {
                            candidate == range && *candidate_label == label
                        })
                    });
            let target = if older {
                ranges[..boundary.unwrap_or(ranges.len())].last()
            } else {
                ranges.get(boundary.map_or(0, |at| at + 1))
            };
            if let Some((range, label, source)) = target {
                let range = range.clone();
                if let Some(mode) = &mut self.copy_mode {
                    mode.whole = false;
                    mode.label = label;
                    mode.source = source.clone().map(|source| {
                        let format = if *label == "Response" {
                            CopyFormat::Markdown
                        } else {
                            CopyFormat::PlainText
                        };
                        (source, format)
                    });
                }
                self.select_copy_range(cells, index, range);
                return;
            }
        }
        if !older {
            self.select_copy_response(cells);
        } else if self.history.has_unloaded_history() {
            self.jump_to_entry(cells, /*index*/ 0);
        }
    }

    /// Keep fitting targets inside a central band, scrolling only to the nearest margin.
    /// Oversized targets show their beginning with context above rather than clipping it.
    pub(super) fn reveal_copy_context(&mut self, cells: &[Arc<dyn HistoryCell>]) {
        if self.copy_mode.is_none() {
            return;
        }
        let Some(selection) = &self.selection else {
            return;
        };
        let (start, end) = (selection.start, selection.end);
        let index = self.resolve(cells, start);
        let Some(layout) = self.layout(cells, index) else {
            return;
        };
        let first = layout.row_for_offset(start.offset);
        // Match block painting: whole-entry highlights include final padding.
        let whole_entry =
            start.offset == layout.content_start() && end.offset == layout.text().len();
        let last = if whole_entry {
            layout.content_end_row()
        } else {
            layout.row_for_offset(end.offset.saturating_sub(1))
        };
        let height = usize::from(self.area.height);
        if height == 0 {
            return;
        }
        let target_height = last.saturating_sub(first) + 1;
        // Reserve a quarter of the viewport, reducing the margin for taller targets.
        let margin = (height / 4)
            .max(1)
            .min(height.saturating_sub(target_height) / 2);
        let bottom_margin = (height / 4)
            .max(1)
            .min(height.saturating_sub(target_height).div_ceil(2));
        let top = self.start(cells);
        let inner_top = self.move_rows(cells, top.0, top.1, margin as isize);
        let inner_bottom = self.move_rows(
            cells,
            top.0,
            top.1,
            height.saturating_sub(bottom_margin + 1) as isize,
        );
        let desired = if target_height < height
            && (index, first) >= inner_top
            && (index, last) <= inner_bottom
        {
            top
        } else {
            let inset = if target_height >= height {
                height / 4
            } else if (index, first) < inner_top {
                margin
            } else {
                height - bottom_margin - target_height
            };
            self.move_rows(cells, index, first, -(inset as isize))
        };
        // Whole entries share the feed's scroll limit even when the command popup closes.
        // An explicit code block or quote keeps its reading margin below the target.
        let (index, row) = if whole_entry {
            desired.min(self.bottom_start(cells))
        } else {
            desired
        };
        if (index, row) != top
            && let Some(layout) = self.layout(cells, index)
        {
            self.read_from_row(cells, index, row, &layout);
        }
    }

    fn select_copy_response(&mut self, cells: &[Arc<dyn HistoryCell>]) -> bool {
        let Some(mode) = &mut self.copy_mode else {
            return false;
        };
        let Some((key, _)) = &mode.response else {
            return false;
        };
        let Some(index) = cells.iter().position(|cell| EntryKey::cell(cell) == *key) else {
            return false;
        };
        mode.whole = true;
        mode.source = None;
        mode.reference_preview = None;
        mode.label = "Whole response";
        let Some(layout) = self.layout(cells, index) else {
            return false;
        };
        self.select_copy_range(cells, index, layout.content_start()..layout.text().len());
        true
    }

    pub(super) fn annotatable_copy_reply(&self) -> Option<&AgentMarkdownCell> {
        self.copy_mode.as_ref()?;
        let selection = self.selection.as_ref()?;
        if selection.start.key != selection.end.key {
            return None;
        }
        self.copy_target_cell()?
            .as_any()
            .downcast_ref::<AgentMarkdownCell>()
            .filter(|reply| reply.interrupted_item.is_none())
    }
}

pub(super) fn take_matching_code(codes: &mut Vec<Arc<str>>, displayed: &str) -> Option<Arc<str>> {
    let displayed = normalized(displayed);
    let at = codes
        .iter()
        .position(|code| normalized(code) == displayed)?;
    Some(codes.remove(at))
}

pub(super) fn normalized(text: &str) -> String {
    crate::markdown::normalize_markdown_for_rendering(text)
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn is_response(cell: &Arc<dyn HistoryCell>) -> bool {
    cell.as_any().is::<AgentMarkdownCell>() || cell.as_any().is::<ProposedPlanCell>()
}

fn response_copy_source(cell: &dyn HistoryCell) -> Option<String> {
    if !cell.as_any().is::<AgentMarkdownCell>() {
        return cell.copy_source().map(str::to_owned);
    }
    // Raw lines retain visible Markdown without hidden directives.
    let markdown = cell
        .raw_lines()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    Some(crate::markdown_render::followup_labels(&markdown).into_owned())
}

fn literal_block_ranges(
    text: &str,
    user: Option<&UserHistoryCell>,
    fenced: &mut Vec<usize>,
) -> Vec<(Range<usize>, &'static str, Option<String>)> {
    use pulldown_cmark::Event;
    use pulldown_cmark::Tag;
    use pulldown_cmark::TagEnd;
    let mut ranges = Vec::new();
    let mut depth = 0;
    let mut code = None;
    for (event, range) in pulldown_cmark::Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::BlockQuote) => {
                if depth == 0 {
                    let source = user
                        .is_none_or(|user| user.message.is_empty())
                        .then(|| crate::markdown_copy::quote_content(&text[range.clone()]));
                    ranges.push((range, "Blockquote", source));
                }
                depth += 1;
            }
            Event::End(TagEnd::BlockQuote) => depth -= 1,
            Event::Start(Tag::CodeBlock(kind)) => {
                code = Some((range.start..range.start, String::new(), kind));
            }
            Event::Text(text) => {
                if let Some((source, content, _)) = code.as_mut() {
                    content.push_str(&text);
                    if source.start == source.end {
                        source.start = range.start;
                    }
                    source.end = range.end;
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((range, content, kind)) =
                    code.take().filter(|(range, _, _)| !range.is_empty())
                {
                    if matches!(kind, pulldown_cmark::CodeBlockKind::Fenced(_)) {
                        fenced.push(range.start);
                    }
                    ranges.push((range, "Code block", Some(content)));
                }
            }
            _ => {}
        }
    }
    ranges
}

#[cfg(test)]
#[path = "copy_mode_tests.rs"]
mod tests;
