use codex_protocol::ThreadId;
use codex_protocol::config_types::CollaborationModeMask;

use super::ChatWidget;
use super::plan_implementation;
use crate::app_event::AppEvent;
use crate::backend_id::BackendId;
use crate::bottom_pane::SelectionAction;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::plan_review::Event;

#[derive(Clone)]
pub(crate) struct CompletedPlan {
    pub(crate) item_id: String,
    pub(crate) markdown: String,
}

impl CompletedPlan {
    pub(crate) fn open_action(self, backend_id: BackendId, thread_id: ThreadId) -> SelectionAction {
        Box::new(move |tx| {
            tx.send(AppEvent::PlanReview(Event::Open {
                backend_id,
                thread_id,
                item_id: self.item_id.clone(),
                markdown: self.markdown.clone(),
            }));
        })
    }
}

pub(super) enum ProposedPlan {
    Completed(CompletedPlan),
    Streamed(String),
}

impl ProposedPlan {
    pub(super) fn markdown(&self) -> &str {
        match self {
            Self::Completed(plan) => &plan.markdown,
            Self::Streamed(markdown) => markdown,
        }
    }
}

impl ChatWidget {
    pub(crate) fn plan_review_origin(&self) -> Option<(BackendId, ThreadId)> {
        Some((self.model_catalog.backend?, self.thread_id?))
    }

    pub(crate) fn current_completed_plan(&self) -> Option<&CompletedPlan> {
        match self.transcript.latest_proposed_plan.as_ref()? {
            ProposedPlan::Completed(plan) => Some(plan),
            ProposedPlan::Streamed(_) => None,
        }
    }

    pub(super) fn record_plan_item(&mut self, item_id: String, text: String) -> (String, String) {
        let (plan, source) = if text.trim().is_empty() {
            let source = self.transcript.plan_delta_buffer.clone();
            (ProposedPlan::Streamed(source.trim().to_owned()), source)
        } else {
            let source = text.clone();
            (
                ProposedPlan::Completed(CompletedPlan {
                    item_id,
                    markdown: text,
                }),
                source,
            )
        };
        let displayed = plan.markdown().to_owned();
        self.transcript.latest_proposed_plan = (!displayed.is_empty()).then_some(plan);
        (displayed, source)
    }

    pub(super) fn plan_implementation_selection(
        &self,
        default_mask: Option<CollaborationModeMask>,
        context_usage_label: Option<&str>,
    ) -> SelectionViewParams {
        let mut params = plan_implementation::selection_view_params(
            default_mask,
            self.transcript
                .latest_proposed_plan
                .as_ref()
                .map(ProposedPlan::markdown),
            context_usage_label,
        );
        if let Some((backend_id, thread_id)) = self.plan_review_origin()
            && let Some(plan) = self.current_completed_plan()
        {
            params.items.push(SelectionItem {
                name: "Annotate this plan".into(),
                description: Some("Review the plan and leave comments".into()),
                actions: vec![plan.clone().open_action(backend_id, thread_id)],
                dismiss_on_select: true,
                ..Default::default()
            });
        }
        params
    }

    pub(super) fn request_plan_review(&mut self) {
        let Some((backend_id, thread_id)) = self.plan_review_origin() else {
            self.add_info_message(
                "There are no completed plans in this conversation.".into(),
                None,
            );
            return;
        };
        self.app_event_tx.send(AppEvent::PlanReview(Event::Select {
            backend_id,
            thread_id,
        }));
    }
}
