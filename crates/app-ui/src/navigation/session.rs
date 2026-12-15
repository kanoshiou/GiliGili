use std::{num::NonZeroU64, rc::Rc};

use app_core::{
    Application,
    accounts::{Identity, Purpose},
    feed::{Page as CardPage, RankCategory, Source},
    snapshots,
};
use gpui_kit::{App, Context, Window};
use serde::{Deserialize, Serialize};
use ui_core::incognito::Incognito;
use ui_detail::SavedPlayback;
use ui_dynamics::FeedTab;
use ui_live::LiveVisit;
use ui_search::SavedSearch;

use super::{ArchivedRoute, Destination, InactiveRoute, Page, Route, Subpage};
use crate::{MainView, PageContent, Settings};

#[derive(Serialize, Deserialize)]
enum SavedRoute {
    Article(app_core::article::ArticleSource, Option<app_core::links::CommentAnchor>),
    Space(app_core::links::SpaceLink),
    Detail(Box<SavedPlayback>),
    Live(LiveVisit),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Session {
    page: Page,
    pub(crate) home: Option<(Source, RankCategory, CardPage)>,
    pub(crate) offset: f32,
    pub(crate) folder: Option<NonZeroU64>,
    dynamics: Option<FeedTab>,
    anchor: Option<(app_core::dynamics::DynamicId, f32)>,
    search: Option<SavedSearch>,
    pub(crate) screen: Option<ui_dynamics::Screen>,
    browse: Option<ui_core::navigation::BrowseSubpage>,
    route: Option<SavedRoute>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    accounts: [Identity; Purpose::ALL.len()],
    session: Session,
}

fn accounts(api: &Application) -> Option<[Identity; Purpose::ALL.len()]> {
    let store = api.accounts().ok()?;
    let mut selected = [Identity::Guest; Purpose::ALL.len()];
    for purpose in Purpose::ALL {
        selected[purpose.index()] = store.selected(purpose).ok()?;
    }
    Some(selected)
}

fn snapshot(selected: &[Identity; Purpose::ALL.len()]) -> snapshots::Snapshot<Stored> {
    snapshots::session(match selected[Purpose::Main.index()] {
        Identity::Guest => None,
        Identity::Saved(uid) => Some(uid),
    })
}

impl Session {
    pub(crate) fn read(api: &Application, settings: &Settings) -> Option<Self> {
        if settings.persistent_incognito || !settings.navigation.resume_session {
            return None;
        }
        let selected = accounts(api)?;
        let stored = snapshot(&selected).read(api.snapshots()).into_value()?;
        if stored.accounts != selected {
            return None;
        }
        let mut session = stored.session;
        if matches!(&session.route, Some(SavedRoute::Detail(detail)) if !detail.available()) {
            session.route = None;
        }
        if let Page::Home(tab) = session.page
            && settings.navigation.available_home_tab(tab) != tab
        {
            session.page = Page::Home(settings.navigation.first_home_tab());
            session.home = None;
        }
        Some(session)
    }

    pub(crate) fn page(&self) -> Page {
        self.page
    }

    pub(crate) fn save(self, api: Application, revision: u64) {
        if let Some(accounts) = accounts(&api) {
            snapshot(&accounts).write_at(api.snapshots(), revision, &Stored { accounts, session: self });
        }
    }
}

impl MainView {
    pub(crate) fn session(&self, cx: &App) -> Option<Session> {
        if !self.settings.navigation.resume_session || cx.global::<Incognito>().is_enabled() {
            return None;
        }
        let detail = match self.history.current() {
            Route::Detail { view, .. } => view
                .read(cx)
                .save_session(cx)
                .map(|detail| SavedRoute::Detail(Box::new(detail))),
            Route::Live { view, .. } => Some(SavedRoute::Live(view.read(cx).visit())),
            Route::Article { view, .. } => {
                let (source, anchor) = view.read(cx).location();
                Some(SavedRoute::Article(source, anchor))
            }
            Route::Space { view, .. } => Some(SavedRoute::Space(view.read(cx).link())),
            _ => None,
        };
        let route = self
            .history
            .routes
            .range(..=self.history.current)
            .rev()
            .map(|visit| &visit.route)
            .find(|route| route.list_page().is_some() || matches!(route, Route::Dynamics { .. }));
        let page = match route {
            Some(Route::Dynamics { .. }) => Page::Section(Destination::Dynamics),
            Some(route) => route.list_page()?,
            None => Page::Home(self.last_home_tab),
        };
        let mut saved = Session {
            page,
            route: detail,
            home: None,
            folder: None,
            offset: 0.,
            dynamics: None,
            anchor: None,
            search: None,
            screen: None,
            browse: route.and_then(Route::browse_subpage),
        };
        match route {
            Some(Route::Dynamics { view, .. }) => {
                saved.dynamics = view.read(cx).feed_tab();
                saved.anchor = view.read(cx).feed_anchor();
                saved.screen = Some(view.read(cx).screen(cx));
            }
            Some(Route::List(_, state)) => match &state.content {
                PageContent::HomeFeed(feed) => {
                    if let Page::Home(tab) = page {
                        saved.home = feed.borrow().save(tab);
                        saved.offset = state.scroll.offset().y.into();
                    }
                }
                PageContent::Favorites { view, .. } => {
                    saved.folder = view.read(cx).current_folder();
                    saved.offset = view.read(cx).session_offset();
                }
                PageContent::Library { view, .. } => saved.offset = view.read(cx).session_offset(),
                PageContent::Search { view, .. } => saved.search = view.read(cx).save_session(cx),
                _ => {}
            },
            _ => {}
        }
        Some(saved)
    }

    pub(crate) fn resume(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.current_page() {
            match &state.content {
                PageContent::Library { view, .. } => {
                    view.update(cx, |list, _| list.restore_offset(session.offset))
                }
                PageContent::Favorites { view, .. } => {
                    view.update(cx, |list, _| list.restore_offset(session.offset))
                }
                _ => {}
            }
        }
        if let Some(browse) = session.browse
            && browse.page() == session.page
        {
            self.history.remember_subpage(Subpage::Browse(browse));
        }
        if let Some(tab) = session.dynamics
            && let Route::Dynamics { view, .. } = self.history.current()
        {
            view.update(cx, |feed, _| feed.resume_tab(tab, session.anchor));
            self.history.remember_subpage(Subpage::Dynamics(tab));
        }
        if let Some(search) = session.search
            && let Some(view) = self.current_search()
        {
            view.update(cx, |view, cx| view.resume(search, window, cx));
        }
        if let Some(route) = session.route {
            let archived = match route {
                SavedRoute::Detail(detail) => ArchivedRoute::Detail(Rc::new(detail.into_visit(cx))),
                SavedRoute::Live(visit) => ArchivedRoute::Live(visit),
                SavedRoute::Space(link) => ArchivedRoute::Inactive(Rc::new(InactiveRoute::Space(link))),
                SavedRoute::Article(source, anchor) => {
                    ArchivedRoute::Inactive(Rc::new(InactiveRoute::Article(source, anchor)))
                }
            };
            self.history.push(Route::Archived(archived));
        }
    }
}
