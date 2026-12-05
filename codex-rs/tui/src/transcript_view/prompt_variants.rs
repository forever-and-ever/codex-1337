use std::collections::HashMap;

use codex_app_server_protocol::ThreadBranchSplit;
use ratatui::style::Stylize;
use ratatui::text::Line;

use super::TranscriptView;
use crate::history_cell::HistoryCell;
use crate::history_cell::UserHistoryCell;
use crate::prompt_order::PromptAnchor;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct VariantBadge {
    version: usize,
    versions: usize,
}

impl VariantBadge {
    pub(super) fn user_heading(badge: Option<Self>) -> Line<'static> {
        let mut line = Line::from("User".bold());
        if let Some(Self { version, versions }) = badge {
            line.push_span(format!(" ({version}/{versions})").bold());
        }
        line
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct PromptVariants(HashMap<PromptAnchor, VariantBadge>);

impl PromptVariants {
    pub(super) fn badge(&self, cell: &dyn HistoryCell) -> Option<VariantBadge> {
        let anchor = cell
            .as_any()
            .downcast_ref::<UserHistoryCell>()?
            .prompt_anchor()?;
        self.0.get(anchor).copied()
    }
}

impl TranscriptView {
    pub(crate) fn set_prompt_variants(&mut self, splits: &[ThreadBranchSplit]) {
        let variants = PromptVariants(
            splits
                .iter()
                .filter_map(|split| {
                    let versions = split.alternatives.len();
                    if versions < 2 {
                        return None;
                    }
                    let version = split.alternatives.iter().position(|alternative| {
                        alternative.turn_id == split.turn_id && alternative.item_id == split.item_id
                    })? + 1;
                    Some((
                        PromptAnchor {
                            turn_id: split.turn_id.clone(),
                            item_id: split.item_id.clone(),
                        },
                        VariantBadge { version, versions },
                    ))
                })
                .collect(),
        );
        if variants != self.prompt_variants {
            self.prompt_variants = variants;
            self.cache.clear();
        }
    }
}
