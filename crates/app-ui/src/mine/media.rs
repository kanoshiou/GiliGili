use std::{cell::RefCell, rc::Rc};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Subscription, Window,
    assets::IconName,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px,
};
use ui_library::{
    library_view::{LibraryList, LibraryView},
    space_view::SpaceSubpage,
};
use super::AccountPage;
use crate::{
    MainView, PageContent, PageState, downloads,
    navigation::{MineTab, Page, Subpage},
    offline_view::OfflinePreview,
    ui::{self, Palette},
};

pub(crate) struct MediaPage {
    account: RefCell<Option<AccountPage>>,
    pub(super) history: Entity<LibraryView>,
    pub(super) later: Entity<LibraryView>,
    offline: Rc<OfflinePreview>,
    _events: [Subscription; 3],
}

impl PageContent {
    pub(crate) fn mine_account(&self) -> Option<&RefCell<Option<AccountPage>>> {
        match self {
            Self::MineAccount(account) => Some(account),
            Self::Media(media) => Some(&media.account),
            _ => None,
        }
    }
}

impl MediaPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let history = cx.new(|cx| LibraryView::preview(LibraryList::History, window, cx));
        let later = cx.new(|cx| LibraryView::preview(LibraryList::WatchLater, window, cx));
        let offline = Rc::new(OfflinePreview::default());
        let preview = offline.clone();
        let events = [
            MainView::subscribe_library(&history, true, window, cx),
            MainView::subscribe_library(&later, false, window, cx),
            cx.observe(&downloads::global(cx), move |view, _, cx| {
                preview.invalidate();
                if view.history.current().mine_tab() == Some(MineTab::Media) {
                    cx.notify();
                }
            }),
        ];
        Self {
            account: RefCell::default(),
            history,
            later,
            offline,
            _events: events,
        }
    }

    pub(super) fn activate(&self, entering: bool, cx: &mut Context<MainView>) {
        if entering {
            downloads::global(cx).update(cx, |queue, cx| queue.check_media(cx));
        }
        for list in [&self.history, &self.later] {
            list.update(cx, |view, cx| view.activate_preview(entering, cx));
        }
    }

    pub(super) fn refresh(&self, cx: &mut Context<MainView>) {
        downloads::global(cx).update(cx, |queue, cx| queue.check_media(cx));
        for list in [&self.history, &self.later] {
            list.update(cx, |view, cx| {
                if view.can_refresh() {
                    view.refresh(cx);
                }
            });
        }
    }
}

impl MainView {
    pub(super) fn media_detail(
        &self,
        title: &'static str,
        body: impl IntoElement,
        palette: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pt_2()
                    .child(
                        Button::new("back-to-media")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("返回媒体库")
                            .on_click(cx.listener(|view, _, window, cx| {
                                if view.history.route_at_offset(-1).and_then(|route| route.list_page())
                                    == Some(Page::Mine(MineTab::Media))
                                {
                                    view.travel(-1, window, cx);
                                } else {
                                    view.open_page(Page::Mine(MineTab::Media), window, cx);
                                }
                            })),
                    )
                    .child(div().w_px().h_4().bg(palette.panel_border()))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title)),
            )
            .child(body)
            .into_any_element()
    }

    pub(super) fn media_page(
        &self,
        media: &MediaPage,
        page: &PageState,
        width: f32,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let profile = self.mine_profile();
        let inset = ui::page::PAGE_INSET * self.settings.scale();
        let body_width = (width - 2. * inset).max(1.);
        if let Some(profile) = &profile {
            profile.update(cx, |view, cx| view.set_layout(width, palette, &self.settings, cx));
            if let Some(Subpage::Space(SpaceSubpage::Content { kind, .. })) = self.history.subpage() {
                return self.media_detail(kind.label(), profile.clone(), palette, cx);
            }
        }
        for list in [&media.history, &media.later] {
            list.update(cx, |view, cx| view.set_layout(body_width, palette, cx));
        }
        let (header, activity) = if let Some(profile) = profile {
            profile.update(cx, |view, cx| view.media_sections(window, cx))
        } else {
            let failed = media
                .account
                .borrow()
                .as_ref()
                .is_some_and(|account| account.view.is_err());
            let header = if failed {
                ui::notice(palette, "无法读取主账号", None)
            } else {
                div().child(Button::new("login-media").small().label("登录主账号").on_click(
                    |_, window, cx| {
                        crate::account_view::open_guest_login(
                            app_core::accounts::Purpose::Main,
                            window,
                            cx,
                        )
                    },
                ))
            };
            (header, None)
        };
        ui::scroll_area(
            &page.scroll,
            div()
                .id("media-library")
                .restrict_scroll_to_axis()
                .px(px(inset))
                .py_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .min_w_0()
                        .child(header)
                        .child(media.history.clone())
                        .child(media.later.clone())
                        .children(activity)
                        .child(self.offline_preview(&media.offline, body_width, palette, cx)),
                ),
        )
        .into_any_element()
    }
}
