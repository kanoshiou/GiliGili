use gpui_kit::{Context, Window};

use ui_core::playback::Departure;

use crate::{MainView, space_view::SpaceSubpage};

use super::{Destination, MineTab, Page, Route, Subpage};

impl MainView {
    pub(crate) fn open_subpage(
        &mut self,
        subpage: Subpage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !subpage.belongs_to(self.history.current()) {
            return;
        }
        self.remember_current_subpage(cx);
        if self.history.subpage().as_ref() == Some(&subpage) {
            return;
        }
        let route = self.history.current().clone();
        self.leave_current_for(Departure::SameView, window, cx);
        self.history.push_at(route, Some(subpage));
        self.show_current(window, cx);
    }

    pub(crate) fn remember_current_subpage(&mut self, cx: &Context<Self>) {
        if self.history.subpage().is_some() {
            return;
        }
        let subpage = match self.history.current() {
            Route::Space { view, .. } => view.read(cx).subpage(cx).map(Subpage::Space),
            Route::Dynamics { view, .. } => view.read(cx).feed_tab().map(Subpage::Dynamics),
            Route::List(Page::Section(Destination::Search), _) => self
                .current_search()
                .map(|view| Subpage::Search(view.read(cx).category())),
            Route::List(Page::Mine(MineTab::Profile | MineTab::Media), _) => self
                .mine_profile()
                .and_then(|view| view.read(cx).subpage(cx))
                .map(Subpage::Space),
            _ => self
                .browse_subpage()
                .map(Subpage::Browse)
                .or_else(|| self.mine_subpage(cx).map(Subpage::Mine)),
        };
        if let Some(subpage) = subpage {
            self.history.remember_subpage(subpage);
        }
    }

    pub(crate) fn restore_space_subpage(
        &mut self,
        subpage: SpaceSubpage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = match self.history.current() {
            Route::Space { view, .. } => Some(view.clone()),
            _ => self.mine_profile(),
        };
        if let Some(space) = space {
            space.update(cx, |view, cx| view.restore_subpage(subpage, window, cx));
        }
    }
}
