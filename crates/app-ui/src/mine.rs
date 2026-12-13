mod library;
mod media;
pub(crate) use media::MediaPage;
mod blacklist;

pub(crate) use blacklist::Blacklist;
use blacklist::BlacklistTab;

use app_core::{
    RequestError,
    accounts::{Identity, Purpose},
    links::SpaceLink,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, Subscription, Window, component::button::Button, div, prelude::*,
};

use ui_core::accounts::AccountChanges;
use crate::{
    MainView, PageContent, PageState,
    favorites_view::Location,
    library_view::LibraryList,
    navigation::{Library, MineTab, Page, Route, Subpage},
    offline_view::{CachePage, OfflineTab},
    relations_view::{OwnRelationsTab, RelationsEvent, RelationsView},
    space_view::SpaceView,
    ui::{
        self, AuthGateEmptyState, Palette,
        page::{PageHeader, PageLayout, library_body_width},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MineSubpage {
    Connections(OwnRelationsTab),
    Offline(OfflineTab),
    Blacklist(BlacklistTab),
}

impl MineSubpage {
    pub(crate) fn page(self) -> MineTab {
        match self {
            Self::Connections(_) => MineTab::Connections,
            Self::Offline(_) => MineTab::Library(Library::Offline),
            Self::Blacklist(_) => MineTab::Blacklist,
        }
    }

    pub(crate) fn default_for(page: MineTab) -> Option<Self> {
        Some(match page {
            MineTab::Connections => Self::Connections(OwnRelationsTab::default()),
            MineTab::Library(Library::Offline) => Self::Offline(OfflineTab::default()),
            MineTab::Blacklist => Self::Blacklist(BlacklistTab::default()),
            _ => return None,
        })
    }
}

pub(crate) struct AccountPage {
    revision: u64,
    view: Result<Option<AccountPageView>, RequestError>,
}

impl AccountPage {
    pub(crate) fn can_refresh(&self, cx: &App) -> bool {
        match &self.view {
            Ok(None) => false,
            Ok(Some(AccountPageView::Connections { view, .. })) => {
                view.read(cx).can_refresh_connections()
            }
            Ok(Some(AccountPageView::Profile { .. })) | Err(_) => true,
        }
    }

    pub(crate) fn refreshing(&self, cx: &App) -> bool {
        match &self.view {
            Ok(Some(AccountPageView::Profile { view, .. })) => view.read(cx).refreshing(),
            Ok(Some(AccountPageView::Connections { view, .. })) => {
                view.read(cx).refreshing_connections()
            }
            _ => false,
        }
    }
}

enum AccountPageView {
    Profile {
        view: Entity<SpaceView>,
        _events: [Subscription; 2],
    },
    Connections {
        view: Entity<RelationsView>,
        _events: [Subscription; 3],
    },
}

impl MainView {
    pub(crate) fn mine_subpage(&self, cx: &Context<Self>) -> Option<MineSubpage> {
        let Route::List(Page::Mine(tab), page) = self.history.current() else {
            return None;
        };
        match (tab, &page.content) {
            (MineTab::Connections, _) => Some(MineSubpage::Connections(
                self.mine_connections()
                    .and_then(|view| view.read(cx).own_tab())
                    .unwrap_or_else(|| self.connection_tab()),
            )),
            (MineTab::Library(Library::Offline), PageContent::Offline(cache)) => {
                Some(MineSubpage::Offline(cache.borrow().tab()))
            }
            (MineTab::Blacklist, _) => Some(MineSubpage::Blacklist(self.blacklist.tab())),
            _ => None,
        }
    }

    pub(crate) fn restore_mine_subpage(
        &mut self,
        tab: MineSubpage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.history.current(), Route::List(Page::Mine(page), _) if *page == tab.page()) {
            return;
        }
        match tab {
            MineSubpage::Connections(tab) => {
                if let Some(view) = self.mine_connections() {
                    view.update(cx, |view, cx| view.select_own_tab(tab, cx));
                }
            }
            MineSubpage::Offline(tab) => self.restore_offline_subpage(tab, cx),
            MineSubpage::Blacklist(tab) => self.restore_blacklist_subpage(tab, window, cx),
        }
    }

    fn connection_tab(&self) -> OwnRelationsTab {
        match self.history.subpage() {
            Some(Subpage::Mine(MineSubpage::Connections(tab))) => tab,
            _ => OwnRelationsTab::default(),
        }
    }

    pub(crate) fn mine_content(
        tab: MineTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageContent {
        match tab {
            MineTab::Media => PageContent::Media(Box::new(MediaPage::new(window, cx))),
            MineTab::Library(Library::History) => {
                Self::library_content(LibraryList::History, window, cx)
            }
            MineTab::Library(Library::WatchLater) => {
                Self::library_content(LibraryList::WatchLater, window, cx)
            }
            MineTab::Library(Library::Favorites | Library::Subscriptions) => {
                let (view, events) = Self::favorites_view(Location::Favorites, window, cx);
                PageContent::Favorites { view, _events: events }
            }
            MineTab::Library(Library::Offline) => PageContent::Offline(CachePage::new(window, cx)),
            MineTab::Profile | MineTab::Connections => PageContent::MineAccount(Default::default()),
            MineTab::Blacklist => PageContent::MineBlacklist,
        }
    }

    pub(crate) fn refresh_mine_account(
        &self,
        entering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Route::List(Page::Mine(tab), page) = self.history.current() else {
            return;
        };
        let Some(account) = page.content.mine_account() else {
            return;
        };
        if let PageContent::Media(media) = &page.content {
            media.activate(entering, cx);
        }
        let connection_tab = self.connection_tab();
        let revision = AccountChanges::revision(cx, Purpose::Main);
        let mut account = account.borrow_mut();
        let replace = account
            .as_ref()
            .is_none_or(|page| page.revision != revision || (entering && page.view.is_err()));
        if replace {
            let identity = self
                .account_view
                .read(cx)
                .snapshot()
                .map(|saved| saved.selected(Purpose::Main))
                .or_else(|_| {
                    app_core::accounts::LoginTarget::selected(&crate::application(cx), Purpose::Main)
                        .map(|target| target.identity)
                        .map_err(RequestError::Retryable)
                });
            let view = identity.map(|identity| {
                let Identity::Saved(uid) = identity else {
                    return None;
                };
                Some(match tab {
                    MineTab::Profile | MineTab::Media => {
                        let (view, events) = Self::space_view(
                            SpaceLink::home(uid),
                            Some(self.account_view.clone()),
                            window,
                            cx,
                        );
                        if *tab == MineTab::Media {
                            let subpage = match self.history.subpage() {
                                Some(Subpage::Space(tab)) => tab,
                                _ => crate::space_view::SpaceSubpage::Home,
                            };
                            view.update(cx, |profile, cx| profile.restore_subpage(subpage, window, cx));
                        }
                        let updates = cx.observe(&view, |view, sender, cx| {
                            if view.mine_profile().as_ref() == Some(&sender) {
                                cx.notify();
                            }
                        });
                        AccountPageView::Profile { view, _events: [events, updates] }
                    }
                    _ => {
                        let view =
                            cx.new(|cx| RelationsView::for_connections(uid, connection_tab, window, cx));
                        let events = cx.subscribe_in(
                            &view,
                            window,
                            |view, sender, event: &RelationsEvent, window, cx| {
                                if view.mine_connections().as_ref() == Some(sender) {
                                    let RelationsEvent::OpenSpace(uid) = *event;
                                    view.open_space(SpaceLink::home(uid), window, cx);
                                }
                            },
                        );
                        let tabs = cx.subscribe_in(
                            &view,
                            window,
                            |view, sender, tab: &OwnRelationsTab, window, cx| {
                                if view.mine_connections().as_ref() == Some(sender) {
                                    view.open_subpage(
                                        Subpage::Mine(MineSubpage::Connections(*tab)),
                                        window,
                                        cx,
                                    );
                                }
                            },
                        );
                        let updates = cx.observe(&view, |view, sender, cx| {
                            if view.mine_connections().as_ref() == Some(&sender) {
                                cx.notify();
                            }
                        });
                        AccountPageView::Connections { view, _events: [events, tabs, updates] }
                    }
                })
            });
            *account = Some(AccountPage { revision, view });
            page.reset_scroll();
            cx.notify();
        }
        if (replace || entering)
            && let Some(Ok(Some(view))) = account.as_ref().map(|page| &page.view)
        {
            match view {
                AccountPageView::Profile { view, .. } => {
                    view.update(cx, |view, cx| view.activate(window, cx));
                }
                AccountPageView::Connections { view, .. } => {
                    view.update(cx, |view, cx| {
                        view.select_own_tab(connection_tab, cx);
                        view.activate(cx);
                    });
                }
            }
        }
    }

    fn mine_account(&self) -> Option<std::cell::Ref<'_, AccountPageView>> {
        let account = self.current_page()?.content.mine_account()?;
        std::cell::Ref::filter_map(account.borrow(), |page| page.as_ref()?.view.as_ref().ok()?.as_ref())
            .ok()
    }

    pub(crate) fn reload_mine_account(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(PageContent::Media(media)) = self.current_page().map(|page| &page.content) {
            media.refresh(cx);
        }
        match self.mine_account().as_deref() {
            Some(AccountPageView::Profile { view, .. }) => {
                view.update(cx, |view, cx| view.refresh(window, cx))
            }
            Some(AccountPageView::Connections { view, .. }) => {
                view.update(cx, |view, cx| view.refresh_connections(cx))
            }
            None => self.refresh_mine_account(true, window, cx),
        }
    }

    pub(crate) fn mine_profile(&self) -> Option<Entity<SpaceView>> {
        match &*self.mine_account()? {
            AccountPageView::Profile { view, .. } => Some(view.clone()),
            _ => None,
        }
    }

    fn mine_connections(&self) -> Option<Entity<RelationsView>> {
        match &*self.mine_account()? {
            AccountPageView::Connections { view, .. } => Some(view.clone()),
            _ => None,
        }
    }

    pub(crate) fn open_mine_connections(
        &mut self,
        tab: OwnRelationsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_page_with_subpage(
            Page::Mine(MineTab::Connections),
            Subpage::Mine(MineSubpage::Connections(tab)),
            window,
            cx,
        );
    }

    pub(crate) fn mine_page(
        &mut self,
        tab: MineTab,
        page: &PageState,
        width: f32,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = match &page.content {
            PageContent::Media(media) => {
                return self.media_page(media, page, width, palette, window, cx);
            }
            PageContent::Library { view, .. } => {
                view.update(cx, |list, cx| list.set_layout(width, palette, cx));
                return self.media_detail(tab.label(), view.clone(), palette, cx);
            }
            PageContent::Favorites { view, .. } => {
                return self.favorites_surface(view.clone(), width, palette, cx);
            }
            PageContent::MineAccount(account) => {
                let account = account.borrow();
                match account.as_ref().map(|page| &page.view) {
                    Some(Ok(Some(AccountPageView::Profile { view, .. }))) => {
                        view.update(cx, |view, cx| view.set_layout(width, palette, &self.settings, cx));
                        return view.clone().into_any_element();
                    }
                    Some(Ok(Some(AccountPageView::Connections { view, .. }))) => {
                        view.update(cx, |view, cx| {
                            view.set_user_card_layout(width, palette, window, cx)
                        });
                        return view.clone().into_any_element();
                    }
                    Some(Ok(None)) => {
                        return AuthGateEmptyState::Mine
                            .render(palette, cx, crate::account_view::open_guest_login)
                            .into_any_element();
                    }
                    Some(Err(error)) => ui::notice(palette, "无法读取主账号", Some(&error.to_string()))
                        .child(Button::new("mine-retry-account").label("重试").on_click(cx.listener(
                            |view, _, window, cx| {
                                view.refresh_mine_account(true, window, cx);
                            },
                        ))),
                    None => ui::notice(palette, "正在读取主账号…", None),
                }
                .into_any_element()
            }
            PageContent::Offline(_) => {
                let body =
                    self.offline_page(&page.scroll, library_body_width(width, window), palette, cx);
                return self.media_detail(Library::Offline.label(), body, palette, cx);
            }
            PageContent::MineBlacklist => {
                return self
                    .blacklist_page(&page.scroll, width, palette, window, cx)
                    .into_any_element();
            }
            _ => unreachable!(),
        };
        PageLayout::new(
            &page.scroll,
            PageHeader::new(tab.label(), palette),
            div().id(tab.label()).child(body),
        )
        .render()
        .into_any_element()
    }
}
