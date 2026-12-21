use super::AgentsOverviewViewState;
use crate::app::thread_browser::BrowserState;

impl AgentsOverviewViewState {
    pub(in crate::app) fn enter_thread_browser(&mut self, browser: BrowserState) {
        self.help = None;
        self.rename_target = None;
        self.completion = None;
        self.browser = browser;
        self.reset_browser_filters();
    }

    pub(in crate::app) fn reset_browser_filters(&mut self) {
        self.history = None;
        self.show_more_selected = false;
        self.browse_selection = None;
        self.search.clear();
        self.searching = false;
        self.input.set_text_clearing_elements("");
        self.status_filter = 0;
        self.scroll = 0;
    }
}
