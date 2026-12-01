//! Returning from history restores the live browser, not the chat underneath it.

use super::AgentsOverviewThread;
use super::AgentsOverviewViewState;
use crate::app::thread_browser::BrowserEntry;
use crate::app::thread_browser::BrowserState;

#[derive(Clone, Debug)]
pub(in crate::app) struct LiveBookmark {
    selected: Option<AgentsOverviewThread>,
    search: String,
    status_filter: usize,
    scroll: usize,
    searching: bool,
}

impl AgentsOverviewViewState {
    pub(in crate::app) fn enter_thread_browser(
        &mut self,
        mut next: BrowserState,
        open: bool,
        selected: Option<AgentsOverviewThread>,
    ) -> Option<AgentsOverviewThread> {
        let previous = self.browser.bookmark.take();
        let returning = open && matches!(next.entry, BrowserEntry::Live);
        if open
            && matches!(self.browser.entry, BrowserEntry::Live)
            && next.entry.history_action().is_some()
        {
            next.bookmark = Some(LiveBookmark {
                selected,
                search: self.search.clone(),
                status_filter: self.status_filter,
                scroll: self.scroll,
                searching: self.searching,
            });
        } else if !returning && open {
            next.bookmark.clone_from(&previous);
        }
        // Focus changes are local. A pending removal or open still belongs to its backend.
        self.help = None;
        self.rename_target = None;
        self.history = None;
        self.show_more_selected = false;
        self.browse_selection = None;
        self.completion = None;
        self.browser = next;
        let bookmark = previous.filter(|_| returning);
        self.search = bookmark
            .as_ref()
            .map_or_else(String::new, |b| b.search.clone());
        self.searching = bookmark.as_ref().is_some_and(|b| b.searching);
        self.input.set_text_clearing_elements(&self.search);
        self.input.set_cursor(self.search.len());
        self.status_filter = bookmark.as_ref().map_or(0, |b| b.status_filter);
        self.scroll = bookmark.as_ref().map_or(0, |b| b.scroll);
        self.restart_history_search();
        bookmark.and_then(|b| b.selected)
    }
}
