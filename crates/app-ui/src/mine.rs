mod library;
mod blacklist;

pub(crate) use blacklist::Blacklist;
use blacklist::BlacklistTab;

use app_core::{RequestError, accounts::Purpose, links::SpaceLink};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, Entity, FontWeight, MouseButton, Subscription, Window,
    assets::IconName,
    component::{
        Icon,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        popover::Popover,
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_core::accounts::AccountChanges;
use crate::{
    MainView, PageContent, PageState, account_view,
    favorites_view::{FavoritesTab, Location},
    library_view::LibraryList,
    navigation::{
        Library, MineTab, Page, Route, Subpage,
        chrome::{INSET, content_width},
    },
    offline_view::{CachePage, OfflineTab},
    relations_view::{OwnRelationsTab, RelationsEvent, RelationsView},
    space_view::SpaceView,
    ui::{
        self, AuthGateEmptyState, Palette,
        page::{PageHeader, PageLayout, library_body_width},
        secondary_sidebar,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MineSubpage {
    Connections(OwnRelationsTab),
    Favorites(FavoritesTab),
    Offline(OfflineTab),
    Blacklist(BlacklistTab),
}

impl MineSubpage {
    pub(crate) fn page(self) -> MineTab {
        match self {
            Self::Connections(_) => MineTab::Connections,
            Self::Favorites(_) => MineTab::Library(Library::Favorites),
            Self::Offline(_) => MineTab::Library(Library::Offline),
            Self::Blacklist(_) => MineTab::Blacklist,
        }
    }

    pub(crate) fn default_for(page: MineTab) -> Option<Self> {
        Some(match page {
            MineTab::Connections => Self::Connections(OwnRelationsTab::default()),
            MineTab::Library(Library::Favorites) => Self::Favorites(FavoritesTab::default()),
            MineTab::Library(Library::Offline) => Self::Offline(OfflineTab::default()),
            MineTab::Blacklist => Self::Blacklist(BlacklistTab::default()),
            _ => return None,
        })
    }
}

pub(crate) struct Layout {
    tab: MineTab,
    sidebar: Option<f32>,
    scale: f32,
}

impl Layout {
    pub(crate) fn new(tab: MineTab, width: f32, scale: f32) -> Self {
        Self {
            tab,
            sidebar: secondary_sidebar::width(
                content_width(width, scale),
                None,
                secondary_sidebar::MIN_WIDTH,
            ),
            scale,
        }
    }

    pub(crate) fn detail_width(&self, width: f32) -> f32 {
        self.sidebar
            .map_or(width, |sidebar| width - (sidebar + INSET) * self.scale)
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
            (MineTab::Library(Library::Favorites), PageContent::Favorites { view, .. }) => {
                Some(MineSubpage::Favorites(view.read(cx).tab()))
            }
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
            MineSubpage::Favorites(tab) => {
                if let Some(view) = self.current_favorites() {
                    view.update(cx, |view, cx| view.set_tab(tab, cx));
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
            MineTab::Library(Library::History) => {
                Self::library_content(LibraryList::History, window, cx)
            }
            MineTab::Library(Library::WatchLater) => {
                Self::library_content(LibraryList::WatchLater, window, cx)
            }
            MineTab::Library(Library::Favorites | Library::Subscriptions) => {
                let location = if tab == MineTab::Library(Library::Favorites) {
                    Location::Favorites
                } else {
                    Location::Subscriptions
                };
                let (view, events) = Self::favorites_view(location, window, cx);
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
        let PageContent::MineAccount(account) = &page.content else {
            return;
        };
        let connection_tab = self.connection_tab();
        let revision = AccountChanges::revision(cx, Purpose::Main);
        let mut account = account.borrow_mut();
        let replace = account
            .as_ref()
            .is_none_or(|page| page.revision != revision || (entering && page.view.is_err()));
        if replace {
            let view = crate::application(cx).space_client().map(|client| {
                client.uid().map(|uid| match tab {
                    MineTab::Profile => {
                        let (view, events) = Self::space_view(SpaceLink::home(uid), true, window, cx);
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
        let PageContent::MineAccount(account) = &self.current_page()?.content else {
            return None;
        };
        std::cell::Ref::filter_map(account.borrow(), |page| page.as_ref()?.view.as_ref().ok()?.as_ref())
            .ok()
    }

    pub(crate) fn reload_mine_account(&self, window: &mut Window, cx: &mut Context<Self>) {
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
            PageContent::Library { view, .. } => {
                view.update(cx, |list, cx| list.set_layout(width, palette, cx));
                return view.clone().into_any_element();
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
                return self.offline_page(&page.scroll, library_body_width(width, window), palette, cx);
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

    pub(crate) fn mine_workspace(
        &self,
        layout: Layout,
        content: AnyElement,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let scale = layout.scale;
        let inset = px(INSET * scale);
        let account = self.mine_account_card(scale, palette, cx);
        let navigation = if let Some(width) = layout.sidebar {
            secondary_sidebar::panel(width, scale, cx)
                .mt(inset)
                .child(account)
                .child(
                    div()
                        .id("mine-sections")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .pb(inset)
                        .child(self.mine_nav_group("个人片库", MineTab::library(), layout.tab, palette, cx))
                        .child(self.mine_nav_group(
                            "个人空间",
                            MineTab::PERSONAL_SPACE,
                            layout.tab,
                            palette,
                            cx,
                        )),
                )
        } else {
            let weak = cx.weak_entity();
            let tabs = MineTab::all().collect::<Vec<_>>();
            div()
                .flex()
                .flex_col()
                .px(inset)
                .pt_3()
                .gap_2()
                .flex_none()
                .child(account)
                .child(
                    Button::new("mine-tab-picker")
                        .secondary()
                        .outline()
                        .label(layout.tab.label())
                        .icon(IconName::ChevronDown)
                        .accessibility_label("我的页面")
                        .w_full()
                        .justify_between()
                        .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                            tabs.iter().fold(menu, |menu, &tab| {
                                let weak = weak.clone();
                                menu.item(
                                    PopupMenuItem::new(tab.label())
                                        .checked(tab == layout.tab)
                                        .icon(tab.icon())
                                        .on_click(move |_, window, cx| {
                                            let _ = weak.update(cx, |view, cx| {
                                                view.open_page(Page::Mine(tab), window, cx);
                                            });
                                        }),
                                )
                            })
                        }),
                )
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(layout.sidebar.is_some(), |pane| pane.pl(inset))
            .when(layout.sidebar.is_none(), |pane| pane.flex_col())
            .child(navigation)
            .child(div().flex().flex_col().flex_1().min_w_0().min_h_0().child(content))
    }

    fn mine_nav_group(
        &self,
        label: &'static str,
        tabs: impl IntoIterator<Item = MineTab>,
        current: MineTab,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_3()
            .border_t_1()
            .border_color(palette.panel_border())
            .child(
                div()
                    .px(px(9. * scale))
                    .text_xs()
                    .text_color(rgb(palette.muted))
                    .child(label),
            )
            .children(tabs.into_iter().map(|tab| {
                secondary_sidebar::item(
                    tab.label(),
                    tab.icon(),
                    tab.label(),
                    tab == current,
                    palette,
                    scale,
                    cx,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.open_page(Page::Mine(tab), window, cx);
                }))
            }))
    }

    fn mine_account_card(&self, scale: f32, palette: Palette, cx: &Context<Self>) -> Popover {
        let (name, profile) = self.main_account(cx);
        let avatar = profile.and_then(|profile| profile.avatar.as_ref());
        let level = profile.and_then(|profile| profile.level);
        let label = format!("切换账号 · {name}");
        let button = Button::new("mine-account")
            .ghost()
            .w_full()
            .h(px(46. * scale))
            .px_2()
            .rounded_md()
            .bg(palette.surface_fill())
            .accessibility_label(label.clone())
            .tooltip(label)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(account_view::avatar(avatar, px(28. * scale), palette))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .children(level.map(|level| {
                        div()
                            .text_xs()
                            .text_color(rgb(palette.accent))
                            .child(format!("LV{level}"))
                    }))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(14. * scale))
                            .text_color(rgb(palette.muted))
                            .flex_none(),
                    ),
            );
        self.account_popover("mine-accounts", button, Anchor::TopLeft, MouseButton::Left, palette)
    }
}
