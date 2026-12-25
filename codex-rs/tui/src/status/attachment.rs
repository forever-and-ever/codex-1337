//! A status request belongs to a panel, not to its provisional startup report.

use super::StatusReport;
use std::cell::RefCell;
use std::rc::Rc;
use std::rc::Weak;
use std::sync::Arc;

type Current = RefCell<Arc<StatusReport>>;
pub(crate) type PanelReport = Rc<Current>;

impl StatusReport {
    pub(crate) fn build_label(&self) -> String {
        crate::version::status_line_version(self.remote_connection.as_ref())
    }
}

#[derive(Clone, Default)]
pub(crate) struct StatusLink(Weak<Current>);

impl StatusLink {
    pub(crate) fn open(report: &Arc<StatusReport>) -> (Self, PanelReport) {
        let panel = Rc::new(RefCell::new(Arc::clone(report)));
        (Self(Rc::downgrade(&panel)), panel)
    }

    pub(crate) fn upgrade(&self) -> Option<Arc<StatusReport>> {
        self.0.upgrade().map(|panel| Arc::clone(&panel.borrow()))
    }

    pub(crate) fn is_open(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(crate) fn attach(&self, build: impl FnOnce() -> StatusReport) -> Option<Arc<StatusReport>> {
        let panel = self.0.upgrade()?;
        let mut report = build();
        // The account has not changed. Its reply may have beaten the thread to the panel.
        let mut current = panel.borrow_mut();
        {
            let quota = current
                .rate_limit_state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = report
                .rate_limit_state
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            next.rate_limits.clone_from(&quota.rate_limits);
            next.refreshing_rate_limits = quota.refreshing_rate_limits;
        }
        *current = Arc::new(report);
        Some(Arc::clone(&current))
    }
}
