use super::super::ChatWidget;

impl ChatWidget {
    pub(in crate::chatwidget) fn attach_status(&mut self) {
        if let Some(report) = self
            .active_status
            .attach(|| self.build_status_report(/*refreshing_rate_limits*/ false))
        {
            self.refresh_reset_action();
            self.request_thread_usage_for_status(&report);
        }
    }
}
