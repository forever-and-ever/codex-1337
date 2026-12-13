//! Item defaults and individual exceptions share an action clock, never a transcript default.

use crate::history_cell::invocation::Action;
use crate::history_cell::invocation::Panel;
use crate::history_cell::invocation::Port;
use crate::history_cell::output_provenance::OutputMode;
use std::collections::HashMap;

mod fields;
type PortChoices = fields::Fields<OutputMode>;

#[derive(Clone, Copy, Default)]
struct Choices {
    input: PortChoices,
    output: PortChoices,
}

impl Choices {
    fn port(self, port: Port) -> PortChoices {
        match port {
            Port::Input => self.input,
            Port::Output => self.output,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Policy {
    revision: u64,
    calls: HashMap<String, Choices>,
    items: HashMap<String, Choices>,
}

impl Policy {
    pub(super) fn has_items(&self) -> bool {
        !self.items.is_empty()
    }

    pub(super) fn has_item(&self, item: &str) -> bool {
        self.items.contains_key(item)
    }

    pub(super) fn panel(&self, id: &str, item: Option<&str>, port: Port, initial: Panel) -> Panel {
        let local = self.calls.get(id).copied().unwrap_or_default().port(port);
        let default = item
            .and_then(|item| self.items.get(item))
            .copied()
            .unwrap_or_default()
            .port(port);
        let (visible, mode) = local.resolve(default, initial.visible(), initial.mode());
        if visible {
            Panel::Visible(mode)
        } else {
            Panel::Hidden(mode)
        }
    }

    #[expect(
        clippy::expect_used,
        reason = "Exhausting viewer actions violates revision ordering"
    )]
    pub(super) fn apply(&mut self, id: &str, item: Option<&str>, action: Action) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("port revision exhausted");
        let (port, gesture) = match action {
            Action::Toggle(port, panel) if item.is_some() => {
                (port, fields::Gesture::GroupToggle(panel.visible()))
            }
            Action::Toggle(port, panel) => (
                port,
                fields::Gesture::CallToggle(panel.visible(), panel.mode()),
            ),
            Action::Format(port, mode) => (port, fields::Gesture::Format(mode)),
        };
        let choices = if let Some(item) = item {
            self.items.entry(item.to_owned()).or_default()
        } else {
            self.calls.entry(id.to_owned()).or_default()
        };
        let choices = match port {
            Port::Input => &mut choices.input,
            Port::Output => &mut choices.output,
        };
        choices.write(self.revision, gesture);
    }

    pub(super) fn remap(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        if let Some(moved) = self.items.remove(from) {
            let target = self.items.entry(to.to_owned()).or_default();
            target.input = target.input.merge(moved.input);
            target.output = target.output.merge(moved.output);
        }
    }
}
