mod detail;

use app_core::{
    favorites::{FavoriteEntry, FavoriteEntryTarget, Folder, Subscription, SubscriptionId},
    pgc::FollowStatus,
};
use gpui_kit::{
    AnyElement, Context, Div, ElementId, FontWeight, Pixels, Stateful, Window,
    accesskit::Role,
    assets::IconName,
    base::Tabs,
    component::{
        Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, Textarea},
        menu::{DropdownMenu, PopupMenuItem},
        tab::{Tab as Segment, TabBar},
    },
    div,
    prelude::*,
    px, rems, rgb,
};

use super::{
    DetailOrigin, Editor, FavoritesEvent, FavoriteOrder, FavoritesTab, FavoritesView, Location,
    NoteKind, Page, Panel, Resources,
    reorder::{Direction, OrderItem, OrderList, OrderRow},
};
use ui_core::snapshot::Read;
use ui_core::{navigation::Library, services::CurrentSettings};
use ui_kit::{
    gallery::{VideoCardMenu, VideoCreator},
    ui::{
        self, AuthGateEmptyState,
        browse::CONTROL_HEIGHT,
        grid::CardGrid,
        page::{
            LibraryToolbar, MediaLayout, PageHeader, PageLayout, RowActions, RowSelection, VideoRow,
            cover_badge, empty_state, icon_button, interactive_row, library_body_width,
            list_playback_button, more_button, primary_cta, search_input, segmented_filter,
            underline_tab, underline_tabs,
        },
    },
};

impl FavoritesView {
    fn caption(&self, text: impl Into<String>) -> Div {
        ui::caption(self.palette).text_sm().child(text.into())
    }

    fn tabs(&self, cx: &Context<Self>) -> Tabs {
        underline_tabs("favorite-tabs").children(FavoritesTab::ALL.map(|tab| {
            underline_tab(("favorite-tab", tab as usize), tab.label(), self.tab == tab, self.palette)
                .disabled(self.work.is_some())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if view.tab != tab {
                        cx.emit(FavoritesEvent::SelectTab(tab));
                    }
                }))
        }))
    }

    fn category_controls(&self, cx: &Context<Self>) -> Option<TabBar> {
        let disabled = self.work.is_some();
        Some(match self.tab {
            FavoritesTab::Anime | FavoritesTab::Films => {
                let options = FollowStatus::FOLLOWING;
                segmented_filter("favorite-follow-filters")
                    .children(
                        options
                            .map(|status| Segment::new().label(follow_label(status)).disabled(disabled)),
                    )
                    .when_some(
                        options.iter().position(|&status| status == self.follow),
                        TabBar::selected_index,
                    )
                    .on_click(cx.listener(move |view, &index: &usize, _, cx| {
                        let status = options[index];
                        if view.follow != status {
                            view.follow = status;
                            view.first(cx);
                        }
                    }))
            }
            FavoritesTab::Notes => {
                let options = [(NoteKind::Private, "未发布笔记"), (NoteKind::Published, "公开笔记")];
                segmented_filter("favorite-note-filters")
                    .children(options.map(|(_, label)| Segment::new().label(label).disabled(disabled)))
                    .when_some(
                        options.iter().position(|&(kind, _)| kind == self.notes),
                        TabBar::selected_index,
                    )
                    .on_click(cx.listener(move |view, &index: &usize, _, cx| {
                        let (kind, _) = options[index];
                        if view.notes != kind {
                            view.notes = kind;
                            view.notice = None;
                            view.first(cx);
                        }
                    }))
            }
            _ => return None,
        })
    }

    fn root_header(&self, title: &'static str, cx: &Context<Self>) -> PageHeader {
        let header = PageHeader::new(title, self.palette);
        if let Some(panel) = self.panel(cx) {
            return header.filter(panel);
        }
        if matches!(self.location, Location::Subscriptions) {
            return header.library_toolbar(LibraryToolbar::default());
        }
        let in_search = self.tab == FavoritesTab::Videos && !self.keyword.is_empty();
        let mut toolbar = LibraryToolbar {
            filters: in_search.then(|| self.resource_order(cx).into_any_element()),
            search: self
                .searchable()
                .then(|| search_input(&self.input, cx).disabled(self.work.is_some())),
            ..LibraryToolbar::default()
        };
        if self.tab == FavoritesTab::Videos && self.uid.is_some() {
            let results = match &self.data {
                Read::Ready(Page::Resources(resources)) if self.source().is_some() => Some(resources),
                _ => None,
            };
            toolbar.primary.push(if in_search {
                self.playback_control(results, cx).into_any_element()
            } else {
                primary_cta("new-favorite-folder", self.palette, cx)
                    .icon(IconName::Plus)
                    .label("新建收藏夹")
                    .disabled(self.busy())
                    .on_click(cx.listener(|view, _, window, cx| view.edit_folder(None, window, cx)))
                    .into_any_element()
            });
            toolbar.more = Some(self.favorite_menu(in_search, cx).into_any_element());
        }
        let mut header = header.library_toolbar(toolbar).filter(self.tabs(cx));
        if let Some(filters) = self.category_controls(cx) {
            header = header.filter(filters);
        }
        if !self.selected_notes.is_empty() {
            header = header.filter(self.note_selection(cx));
        }
        header
    }

    fn favorite_menu(&self, has_resources: bool, cx: &Context<Self>) -> impl IntoElement {
        let sortable = self.folders.iter().filter(|folder| !folder.is_default()).count() >= 2;
        let view = cx.weak_entity();
        more_button("favorite-actions")
            .h(CONTROL_HEIGHT)
            .disabled(self.busy())
            .dropdown_menu(move |menu, _, _| {
                let menu = if has_resources {
                    let create_view = view.clone();
                    menu.item(PopupMenuItem::new("新建收藏夹").icon(IconName::Plus).on_click(
                        move |_, window, cx| {
                            let _ =
                                create_view.update(cx, |view, cx| view.edit_folder(None, window, cx));
                        },
                    ))
                } else {
                    menu
                };
                let sort_view = view.clone();
                menu.item(PopupMenuItem::new("收藏夹排序").disabled(!sortable).on_click(
                    move |_, _, cx| {
                        let _ = sort_view.update(cx, |view, cx| {
                            view.panel = Some(Panel::FolderOrder(OrderList::new(view.folders.clone())));
                            view.scroll.set_offset(Default::default());
                            cx.notify();
                        });
                    },
                ))
            })
    }

    fn resource_order(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let selected = self.order;
        let reverse = self.reverse;
        let searchable = self.searchable();
        let directions = [(false, "页码正序"), (true, "页码倒序")];
        let direction = directions[usize::from(reverse)].1;
        let label = match (searchable, reverse) {
            (true, true) => format!("{} · 倒序", selected.label()),
            (true, false) => selected.label().to_owned(),
            (false, _) => direction.to_owned(),
        };
        Button::new("favorite-order")
            .small()
            .ghost()
            .h(CONTROL_HEIGHT)
            .dropdown_caret(true)
            .label(label)
            .disabled(self.busy())
            .dropdown_menu(move |mut menu, _, _| {
                if searchable {
                    for order in FavoriteOrder::ALL {
                        let view = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(order.label()).checked(order == selected).on_click(
                                move |_, _, cx| {
                                    let _ = view.update(cx, |view, cx| {
                                        if view.order != order {
                                            view.order = order;
                                            view.first(cx);
                                        }
                                    });
                                },
                            ),
                        );
                    }
                    menu = menu.separator();
                }
                directions.into_iter().fold(menu, |menu, (direction, label)| {
                    let view = view.clone();
                    menu.item(PopupMenuItem::new(label).checked(reverse == direction).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if view.reverse != direction {
                                    view.reverse = direction;
                                    view.first(cx);
                                }
                            });
                        },
                    ))
                })
            })
    }

    fn playback_control(
        &self,
        resources: Option<&Resources>,
        cx: &Context<Self>,
    ) -> ui::page::ListPlaybackButton {
        let tooltip = match self.location {
            Location::Detail { id: SubscriptionId::Season(_), .. } => "播放此合集中的全部视频",
            _ => "播放当前收藏列表",
        };
        list_playback_button(
            "favorite-playback",
            !self.busy() && resources.is_some_and(|resources| !resources.items.is_empty()),
            tooltip,
            self.palette,
            cx,
            Self::play_list,
        )
    }

    fn subscription_button(
        &self,
        element: impl Into<gpui_kit::ElementId>,
        id: SubscriptionId,
        subscribed: bool,
        cx: &Context<Self>,
    ) -> Button {
        let label = match (id, subscribed) {
            (SubscriptionId::Folder(_), false) => "收藏此收藏夹",
            (SubscriptionId::Folder(_), true) => "取消收藏夹订阅",
            (SubscriptionId::Season(_), false) => "订阅合集",
            (SubscriptionId::Season(_), true) => "取消合集订阅",
        };
        Button::new(element)
            .label(label)
            .disabled(self.busy())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.change(window, cx, None, move |api, account| {
                    api.favorites().set_favorite_subscription(account, id, !subscribed)
                });
            }))
    }

    fn note_selection(&self, cx: &Context<Self>) -> Div {
        bar()
            .child(self.caption(format!("已选 {} 条笔记", self.selected_notes.len())))
            .child(
                Button::new("delete-selected-notes")
                    .small()
                    .label("删除所选笔记")
                    .disabled(self.busy())
                    .on_click(cx.listener(|view, _, _, cx| {
                        let ids = view.selected_notes.iter().copied().collect();
                        view.confirm_note_deletion(view.notes, ids, cx);
                    })),
            )
            .child(
                Button::new("clear-note-selection")
                    .small()
                    .ghost()
                    .label("清空选择")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.selected_notes.clear();
                        cx.notify();
                    })),
            )
    }

    fn card(
        &self,
        id: impl Into<ElementId>,
        title: &str,
        subtitle: &str,
        cover: Option<&String>,
        event: Option<FavoritesEvent>,
        creator: Option<VideoCreator>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let element = div()
            .id(id)
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap_3()
            .children(cover.map(|cover| self.media_row(cx).thumbnail(ui::video_cover(Some(cover)))))
            .child(self.card_text(title, subtitle));
        self.card_link(element, title, cover.map(String::as_str), event, creator, cx)
    }

    fn card_link(
        &self,
        element: Stateful<Div>,
        title: &str,
        cover: Option<&str>,
        event: Option<FavoritesEvent>,
        creator: Option<VideoCreator>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let accent = self.palette.accent;
        let hover = self.palette.hover_fill();
        let video = match &event {
            Some(FavoritesEvent::Video { link, card, .. }) => {
                let link = link.clone();
                let card = card.clone();
                Some(VideoCardMenu::new(link.clone(), title, cover, creator).on_play(cx.listener(
                    move |_, _, _, cx| {
                        cx.emit(FavoritesEvent::Video {
                            link: link.clone(),
                            card: card.clone(),
                            play_now: true,
                        });
                    },
                )))
            }
            Some(FavoritesEvent::Open(target)) => {
                VideoCardMenu::from_link(target, title, cover, creator)
            }
            _ => None,
        };
        let element = element.when_some(event, |item, event| {
            item.role(Role::Link)
                .aria_label(title.to_owned())
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |item| item.text_color(rgb(accent)))
                .focus_visible(move |item| item.bg(hover).text_color(rgb(accent)))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
        });
        VideoCardMenu::bind(element, video)
    }

    fn card_text(&self, title: &str, subtitle: &str) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .line_clamp(2)
                    .child(title.to_owned()),
            )
            .when(!subtitle.is_empty(), |item| item.child(self.caption(subtitle).line_clamp(2)))
    }

    fn media_row(&self, cx: &Context<Self>) -> ui::MediaRow {
        let scale = cx.global::<ui_core::services::CurrentSettings>().0.scale();
        ui::MediaRow::new(ui_kit::ui::page::content_width(self.width, scale), scale)
    }

    fn item(&self, cx: &Context<Self>) -> Div {
        bar()
            .flex_nowrap()
            .min_h(self.media_row(cx).height)
            .gap(px(12.))
            .py(px(8.))
    }

    fn collection_grid(&self, window: &Window, cx: &Context<Self>) -> (CardGrid, Pixels, Pixels) {
        let settings = &cx.global::<CurrentSettings>().0;
        let width = library_body_width(self.width, window);
        let grid = CardGrid::browse(width, settings);
        let height = px((grid.width * 9. / 16.).min(200. * settings.scale()));
        (grid, height, height + px(96. * settings.scale()))
    }

    fn collection_card(
        &self,
        id: impl Into<ElementId>,
        folder: &Folder,
        subtitle: String,
        cover_height: Pixels,
        detail: Option<Location>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let accent = rgb(self.palette.accent);
        let hover = self.palette.hover_fill();
        let show_count = matches!(detail, Some(Location::Detail { origin: DetailOrigin::Folder, .. }));
        let cover = match &folder.cover {
            Some(cover) => ui::video_cover(Some(cover)),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(self.palette.chrome).opacity(self.palette.interface_alpha()))
                .child(
                    Icon::new(IconName::Bookmark)
                        .size(rems(2.))
                        .text_color(rgb(self.palette.muted)),
                ),
        };
        interactive_row(id, self.palette)
            .relative()
            .min_w_0()
            .overflow_hidden()
            .border_1()
            .border_color(self.palette.panel_border())
            .bg(self.palette.surface_fill())
            .child(
                div()
                    .id("open-collection")
                    .min_w_0()
                    .when_some(detail, |card, detail| {
                        card.role(Role::Link)
                            .aria_label(folder.title.clone())
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(move |card| card.text_color(accent))
                            .focus_visible(move |card| card.bg(hover).text_color(accent))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(FavoritesEvent::Show(detail.clone()));
                            }))
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(cover_height)
                            .child(cover)
                            .children(show_count.then(|| cover_badge(folder.media_count.to_string()))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_clamp(2)
                                    .child(folder.title.clone()),
                            )
                            .child(self.caption(subtitle)),
                    ),
            )
    }

    fn folder_grid(&self, window: &Window, cx: &Context<Self>) -> Div {
        let (grid, cover_height, height) = self.collection_grid(window, cx);
        div().child(grid.items(self.folders.len(), height, cx, move |view, index, cx| {
            let folder = view.folders.get(index)?;
            Some(
                view.collection_card(
                    ("favorite-folder", index),
                    folder,
                    if folder.is_public() {
                        "公开".into()
                    } else {
                        "私密".into()
                    },
                    cover_height,
                    Some(Location::Detail {
                        id: SubscriptionId::Folder(folder.id),
                        title: folder.title.clone(),
                        origin: DetailOrigin::Folder,
                    }),
                    cx,
                )
                .into_any_element(),
            )
        }))
    }

    fn category_entry(&self, index: usize, item: &FavoriteEntry, cx: &Context<Self>) -> Stateful<Div> {
        let row = VideoRow::new(
            ("favorite-entry-row", index),
            MediaLayout::List,
            self.media_row(cx),
            self.palette,
        );
        let content = row.content(
            &item.title,
            &item.subtitle,
            item.cover.as_ref().map(|cover| ui::video_cover(Some(cover))),
        );
        let card = self.card_link(
            content,
            &item.title,
            item.cover.as_deref(),
            item.link.clone().map(FavoritesEvent::Open),
            None,
            cx,
        );
        if let Some(FavoriteEntryTarget::Note { kind, id }) = item.action {
            let busy = self.busy() || self.panel.is_some();
            let checked = self.selected_notes.contains(&id);
            let checkbox = Checkbox::new("select-favorite-note")
                .accessibility_label(format!("选择 {}", item.title))
                .checked(checked)
                .disabled(busy)
                .on_click(cx.listener(move |view, _: &bool, _, cx| view.toggle_note(id, cx)));
            return row
                .selection(Some(RowSelection::checkbox_only(checkbox, checked)))
                .actions(Some(
                    RowActions::default().child(
                        icon_button("remove-favorite-note", IconName::Trash, "删除笔记")
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.confirm_note_deletion(kind, vec![id], cx)
                            })),
                    ),
                ))
                .render(card);
        }
        let actions = item.action.map(|action| {
            let actions = RowActions::default();
            let actions = if let FavoriteEntryTarget::Pgc { season, status } = action {
                let view = cx.entity().downgrade();
                actions.child(
                    Button::new(("favorite-follow-status", index))
                        .small()
                        .label(follow_label(status))
                        .disabled(self.busy())
                        .dropdown_menu(move |mut menu, _, _| {
                            for next in
                                FollowStatus::FOLLOWING.into_iter().filter(|next| *next != status)
                            {
                                let view = view.clone();
                                menu = menu.item(PopupMenuItem::new(follow_label(next)).on_click(
                                    move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.set_pgc_follow(season, status, next, window, cx);
                                        });
                                    },
                                ));
                            }
                            menu
                        }),
                )
            } else {
                actions
            };
            actions.child(
                icon_button(
                    "remove-favorite-entry",
                    IconName::Trash,
                    match action {
                        FavoriteEntryTarget::Pgc { .. } => "取消追更",
                        _ => "取消收藏",
                    },
                )
                .disabled(self.busy())
                .on_click(cx.listener(move |view, _, window, cx| {
                    if let FavoriteEntryTarget::Pgc { season, status } = action {
                        view.set_pgc_follow(season, status, FollowStatus::Unfollowed, window, cx);
                    } else {
                        view.change(window, cx, None, move |api, account| {
                            api.favorite_categories().remove_favorite_entry(account, action)
                        });
                    }
                })),
            )
        });
        row.actions(actions).render(card)
    }

    fn subscription_grid(&self, items: &[Subscription], window: &Window, cx: &Context<Self>) -> Div {
        let (grid, cover_height, height) = self.collection_grid(window, cx);
        div().child(grid.items(items.len(), height, cx, move |view, index, cx| {
            let Read::Ready(Page::Subscriptions(page)) = &view.data else {
                return None;
            };
            let item = page.items.get(index)?;
            let kind = match item.id {
                SubscriptionId::Folder(_) => "收藏夹",
                SubscriptionId::Season(_) => "视频合集",
            };
            let subtitle = if item.available {
                format!("{kind} · {} 个内容", item.folder.media_count)
            } else {
                format!("{kind} · 已失效")
            };
            Some(
                view.collection_card(
                    ("favorite-subscription", index),
                    &item.folder,
                    subtitle,
                    cover_height,
                    item.available.then(|| Location::Detail {
                        id: item.id,
                        title: item.folder.title.clone(),
                        origin: DetailOrigin::Subscription,
                    }),
                    cx,
                )
                .child(
                    div().absolute().right_2().top_2().child(
                        RowActions::default().child(
                            view.subscription_button(
                                ("remove-favorite-subscription", index),
                                item.id,
                                true,
                                cx,
                            )
                            .small()
                            .bg(rgb(view.palette.popover)),
                        ),
                    ),
                )
                .into_any_element(),
            )
        }))
    }

    fn empty(&self) -> Div {
        match self.location {
            Location::Favorites if self.tab == FavoritesTab::Videos && !self.keyword.is_empty() => {
                empty_state(IconName::Search, "没有匹配的内容", None, self.palette)
            }
            Location::Favorites if self.tab == FavoritesTab::Videos => {
                empty_state(IconName::Folder, "暂无收藏夹", None, self.palette)
            }
            Location::Favorites => empty_state(IconName::Star, "暂无收藏", None, self.palette),
            Location::Subscriptions => empty_state(IconName::Bookmark, "暂无订阅", None, self.palette),
            Location::Detail { .. } => ui::notice(
                self.palette,
                if self.keyword.is_empty() {
                    "暂无内容"
                } else {
                    "没有匹配的内容"
                },
                None,
            ),
        }
    }

    fn body(&self, window: &Window, cx: &Context<Self>) -> Div {
        match &self.data {
            Read::Idle | Read::Loading { .. } => ui::notice(self.palette, "正在加载…", None),
            Read::Failed(error) if error.needs_sign_in() => {
                ui::notice(self.palette, "需要登录", Some(&error.to_string())).child(
                    ui_account::login_button(
                        "login-favorites",
                        app_core::accounts::Purpose::Main,
                        cx,
                        |view, _, cx| {
                            view.refresh_account(cx);
                        },
                    ),
                )
            }
            Read::Failed(error) => {
                let title = if matches!(self.location, Location::Subscriptions) {
                    "无法加载订阅"
                } else {
                    "无法加载收藏"
                };
                ui::notice(self.palette, title, Some(&error.to_string())).child(
                    Button::new("retry-favorites")
                        .label("重试")
                        .on_click(cx.listener(|view, _, _, cx| view.load(cx))),
                )
            }
            Read::Ready(Page::Guest) => match self.location {
                Location::Subscriptions => AuthGateEmptyState::Subscriptions,
                _ => AuthGateEmptyState::Favorites,
            }
            .render(self.palette, cx, ui_account::open_guest_login),
            Read::Ready(Page::Resources(resources)) => self.resource_rows(resources, window, cx),
            Read::Ready(Page::Entries(page)) if !page.items.is_empty() => {
                let width = library_body_width(self.width, window);
                let grid = CardGrid::fit(width, 8. * cx.global::<CurrentSettings>().0.scale(), 1);
                div().child(grid.items(
                    page.items.len(),
                    self.media_row(cx).height,
                    cx,
                    |view, index, cx| {
                        let Read::Ready(Page::Entries(page)) = &view.data else {
                            return None;
                        };
                        Some(
                            view.category_entry(index, page.items.get(index)?, cx)
                                .into_any_element(),
                        )
                    },
                ))
            }
            Read::Ready(Page::Subscriptions(page)) if !page.items.is_empty() => {
                self.subscription_grid(&page.items, window, cx)
            }
            _ => self.empty(),
        }
    }

    fn order_rows(&self, cx: &Context<Self>) -> Option<Vec<OrderRow>> {
        match self.panel.as_ref()? {
            Panel::FolderOrder(order) => Some(
                order
                    .items
                    .iter()
                    .enumerate()
                    .map(|(index, folder)| {
                        let card = self.card(
                            "favorite-order-card",
                            &folder.title,
                            &folder_summary(folder),
                            folder.cover.as_ref(),
                            None,
                            None,
                            cx,
                        );
                        self.order_row(order, index, card, cx)
                    })
                    .collect(),
            ),
            Panel::ResourceOrder { order, .. } => Some(
                order
                    .items
                    .iter()
                    .enumerate()
                    .map(|(index, (_, item))| {
                        let card = self.card(
                            "favorite-order-card",
                            &item.title,
                            &item.subtitle,
                            item.cover.as_ref(),
                            None,
                            None,
                            cx,
                        );
                        self.order_row(order, index, card, cx)
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    fn order_row<T: OrderItem>(
        &self,
        order: &OrderList<T>,
        index: usize,
        card: AnyElement,
        cx: &Context<Self>,
    ) -> OrderRow {
        let key = order.items[index].key();
        let buttons = Direction::ALL.map(|direction| {
            Button::new(direction.label())
                .small()
                .label(direction.label())
                .disabled(self.busy() || order.destination(index, direction).is_none())
                .on_click(cx.listener(move |view, event: &gpui_kit::ClickEvent, _, cx| {
                    view.move_order_item(key, direction, event.is_keyboard(), cx);
                }))
        });
        OrderRow {
            id: key.element_id(),
            revision: order.revision,
            child: self
                .item(cx)
                .flex_shrink_0()
                .bg(self.palette.field_fill())
                .block_mouse_except_scroll()
                .child(card)
                .children(buttons)
                .into_any_element(),
        }
    }

    fn editor(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        let locked = editor.folder.as_ref().is_some_and(Folder::is_default);
        let busy = self.busy();
        let selected_cover = editor
            .local_cover
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        bar()
            .child(Input::new(&editor.title).w(rems(16.)).disabled(locked || busy))
            .when(!locked, |bar| {
                bar.child(Textarea::new(&editor.intro).w(rems(21.)).h(rems(4.5)).disabled(busy))
                    .child(
                        Button::new("choose-favorite-cover")
                            .label("选择封面")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| view.choose_cover(cx))),
                    )
                    .when_some(selected_cover, |bar, name| bar.child(self.caption(name)))
                    .when(editor.cover.is_some() || editor.local_cover.is_some(), |bar| {
                        bar.child(
                            Button::new("clear-favorite-cover")
                                .label("移除封面")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(Panel::Editor(editor)) = &mut view.panel {
                                        editor.cover = None;
                                        editor.local_cover = None;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
            })
            .child(
                choice(
                    "favorite-folder-privacy",
                    if editor.public { "公开" } else { "私密" },
                    editor.public,
                )
                .disabled(busy)
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(Panel::Editor(editor)) = &mut view.panel {
                        editor.public = !editor.public;
                        cx.notify();
                    }
                })),
            )
            .child(
                Button::new("save-favorite-folder")
                    .primary()
                    .label("保存收藏夹")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.save_folder(window, cx))),
            )
    }

    fn panel(&self, cx: &Context<Self>) -> Option<Div> {
        let busy = self.busy();
        let inside = match self.panel.as_ref()? {
            Panel::Editor(editor) => self.editor(editor, cx),
            Panel::FolderOrder(_) => bar().child(
                Button::new("save-favorite-folder-order")
                    .primary()
                    .label("保存收藏夹顺序")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.save_folder_order(window, cx))),
            ),
            Panel::ResourceOrder { .. } => bar().child(
                Button::new("save-favorite-resource-order")
                    .primary()
                    .label("保存视频顺序")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.save_resource_order(window, cx))),
            ),
            Panel::Confirm(confirm) => bar().child(self.caption(confirm.title())).child(
                Button::new("confirm-favorite-change")
                    .primary()
                    .label("确认")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.confirm(window, cx))),
            ),
            Panel::Share { folder, text } => {
                let folder = *folder;
                let text = text.clone();
                bar().child(Input::new(&text).w(rems(21.)).disabled(busy)).child(
                    Button::new("publish-favorite-folder")
                        .primary()
                        .label("发布动态")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            let text = text.read(cx).value().to_string();
                            view.change(
                                window,
                                cx,
                                Some("已分享到动态".into()),
                                move |api, account| {
                                    api.favorites().share_favorite_folder(account, folder, &text)
                                },
                            );
                        })),
                )
            }
        };
        Some(
            inside.child(
                Button::new("close-favorite-panel")
                    .ghost()
                    .label("取消")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.dismiss_panel(cx);
                    })),
            ),
        )
    }

    fn pager(&self, cx: &Context<Self>) -> Option<Div> {
        let Read::Ready(data) = &self.data else {
            return None;
        };
        let previous = self.page > 1;
        let next = data.has_more();
        if !previous && !next {
            return None;
        }
        let label = match data {
            Page::Resources(data) => match self.last_page {
                Some(total) => format!("{} / {total}", data.server_page),
                None => format!("第 {} 页", data.server_page),
            },
            _ => format!("第 {} 页", self.page),
        };
        Some(
            bar()
                .justify_center()
                .pb_2()
                .child(
                    icon_button("previous-favorite-page", IconName::ChevronLeft, "上一页")
                        .disabled(!previous || self.busy())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.page -= 1;
                            view.load(cx);
                        })),
                )
                .child(self.caption(label).font_features(ui::tabular_numbers()))
                .child(
                    icon_button("next-favorite-page", IconName::ChevronRight, "下一页")
                        .disabled(!next || self.busy())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.page += 1;
                            view.load(cx);
                        })),
                ),
        )
    }
}

impl Render for FavoritesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.data, Read::Ready(Page::Guest)) {
            return self.body(window, cx);
        }
        let reveal = match self.panel.as_mut() {
            Some(Panel::FolderOrder(order)) => order.take_reveal(),
            Some(Panel::ResourceOrder { order, .. }) => order.take_reveal(),
            _ => None,
        };
        if let Some(index) = reveal {
            self.scroll.scroll_to_item(index);
        }
        let list = div().id("favorite-items");
        let list = if let Some(rows) = self.order_rows(cx) {
            list.flex().flex_col().gap_2().children(rows)
        } else {
            list.child(self.body(window, cx))
        };
        let mut header = match &self.location {
            Location::Favorites | Location::Subscriptions => {
                let title = match self.location {
                    Location::Favorites => Library::Favorites,
                    _ => Library::Subscriptions,
                }
                .label();
                self.root_header(title, cx)
            }
            Location::Detail { title, .. } => {
                let resources = match &self.data {
                    Read::Ready(Page::Resources(resources)) => Some(resources),
                    _ => None,
                };
                self.detail_header(title, resources, cx)
            }
        };
        if let Some(notice) = &self.notice {
            header = header.filter(self.caption(notice));
        }
        if self.work.is_some() {
            header = header.filter(self.caption("正在处理…"));
        }
        PageLayout::library(&self.scroll, header, list)
            .footer(self.panel.is_none().then(|| self.pager(cx)).flatten())
            .render()
    }
}

fn bar() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn choice(id: impl Into<gpui_kit::ElementId>, label: &'static str, selected: bool) -> Button {
    let button = Button::new(id).label(label);
    if selected {
        button.primary()
    } else {
        button.ghost()
    }
}

fn folder_summary(folder: &Folder) -> String {
    let privacy = if folder.is_public() { "公开" } else { "私密" };
    format!("{privacy} · {} 个内容", folder.media_count)
}

fn follow_label(status: FollowStatus) -> &'static str {
    match status {
        FollowStatus::Finished => "看过",
        _ => status.label(),
    }
}
