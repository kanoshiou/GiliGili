use std::rc::Rc;

use app_core::{
    article::ArticleSource,
    links::{CommentAnchor, SpaceLink},
};
use gpui_kit::{App, AppContext, Context, ScrollHandle, Window};

use crate::{
    MainView, PageContent, PageState,
    dynamics_view::Screen,
    favorites_view::FavoritesVisit,
    library_view::LibraryVisit,
    pgc_reviews::{PgcReviews, ReviewsVisit},
    search_view::SearchVisit,
};

use super::{Destination, MineTab, Page, Route};

#[derive(Clone)]
pub(crate) enum InactiveRoute {
    List(Page),
    Search(Box<SearchVisit>),
    Settings(Page, String),
    Library(MineTab, Box<LibraryVisit>),
    MineFavorites(MineTab, Box<FavoritesVisit>),
    Article(ArticleSource, Option<CommentAnchor>),
    Dynamics(Screen),
    Space(SpaceLink),
    Favorites(Option<MineTab>, Box<FavoritesVisit>),
    PgcReviews(Box<ReviewsVisit>),
}

impl InactiveRoute {
    pub(crate) fn capture(route: &Route, cx: &App) -> Option<Self> {
        Some(match route {
            Route::List(page, state) => match &state.content {
                PageContent::Media(_) => return None,
                PageContent::Search { view, .. } => Self::Search(Box::new(view.read(cx).visit(cx))),
                PageContent::Settings(visit) => {
                    Self::Settings(*page, visit.search_text(cx))
                }
                PageContent::Library { view, .. } => {
                    Self::Library(route.mine_tab()?, Box::new(view.read(cx).visit(cx)))
                }
                PageContent::Favorites { view, .. } => {
                    Self::MineFavorites(route.mine_tab()?, Box::new(view.read(cx).visit(cx)))
                }
                _ => Self::List(*page),
            },
            Route::Article { view, .. } => {
                let (source, anchor) = view.read(cx).location();
                Self::Article(source, anchor)
            }
            Route::Dynamics { view, .. } => Self::Dynamics(view.read(cx).screen(cx)),
            Route::Space { view, .. } => Self::Space(view.read(cx).link()),
            Route::Favorites { view, mine, .. } => {
                Self::Favorites(*mine, Box::new(view.read(cx).visit(cx)))
            }
            Route::PgcReviews(view) => Self::PgcReviews(Box::new(view.read(cx).visit(cx))),
            _ => return None,
        })
    }

    pub(crate) fn page(&self) -> Option<Page> {
        match self {
            Self::List(page) | Self::Settings(page, _) => Some(*page),
            Self::Search(_) => Some(Page::Section(Destination::Search)),
            Self::Library(tab, _) | Self::MineFavorites(tab, _) => Some(Page::Mine(*tab)),
            _ => None,
        }
    }

    pub(crate) fn destination(&self) -> Option<Destination> {
        match self {
            Self::Dynamics(_) => Some(Destination::Dynamics),
            Self::Favorites(Some(_), _) => Some(Destination::Me),
            _ => self.page().map(Page::destination),
        }
    }

    pub(crate) fn mine_tab(&self) -> Option<MineTab> {
        match self {
            Self::Favorites(tab, _) => *tab,
            _ => match self.page()? {
                Page::Mine(tab) => Some(tab),
                _ => None,
            },
        }
    }
}

impl MainView {
    pub(crate) fn restore_inactive(
        &self,
        route: InactiveRoute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Route {
        let list_route = |page, window: &mut Window, cx: &mut Context<Self>| {
            Self::list_route(
                page,
                &self.settings,
                self.home_feeds.recommendation_source(&self.settings.feed),
                &self.account_view,
                &self.settings_view,
                window,
                cx,
            )
        };
        match route {
            InactiveRoute::List(page) => list_route(page, window, cx),
            InactiveRoute::Search(visit) => {
                let route = list_route(Page::Section(Destination::Search), window, cx);
                if let Route::List(_, state) = &route
                    && let PageContent::Search { view, .. } = &state.content
                {
                    view.update(cx, |view, cx| view.restore_visit(*visit, window, cx));
                }
                route
            }
            InactiveRoute::Settings(page, text) => {
                let route = list_route(page, window, cx);
                if let Route::List(_, state) = &route
                    && let PageContent::Settings(visit) = &state.content
                {
                    visit.restore_search(text, window, cx);
                }
                route
            }
            InactiveRoute::Library(tab, visit) => {
                let content = Self::restore_library_content(*visit, window, cx);
                PageState::list(Page::Mine(tab), ScrollHandle::new(), content)
            }
            InactiveRoute::MineFavorites(tab, visit) => {
                let (view, events) = Self::restore_favorites(*visit, window, cx);
                PageState::list(
                    Page::Mine(tab),
                    ScrollHandle::new(),
                    PageContent::Favorites { view, _events: events },
                )
            }
            InactiveRoute::Article(source, anchor) => Self::article_route(source, anchor, window, cx),
            InactiveRoute::Dynamics(screen) => Self::dynamics_route(screen, window, cx),
            InactiveRoute::Space(link) => {
                let (view, events) = Self::space_view(link, None, window, cx);
                Route::Space { view, _events: Rc::new(events) }
            }
            InactiveRoute::Favorites(mine, visit) => {
                let (view, events) = Self::restore_favorites(*visit, window, cx);
                Route::Favorites { view, _events: Rc::new(events), mine }
            }
            InactiveRoute::PgcReviews(visit) => {
                Route::PgcReviews(cx.new(|cx| PgcReviews::restore(*visit, window, cx)))
            }
        }
    }
}
