use std::num::NonZeroU64;

use app_core::{
    comments::Source as CommentSource,
    links::{LinkTarget, VideoId},
    messages::{ShareCard, ShareSource},
    space::content::{ContentItem, ContentKind, ItemTarget, Medal, Profile, SpaceTab, VideoMetadata},
};
use chrono::{DateTime, Utc};
use gpui_kit::{
    Anchor, AnyElement, Context, Div, FontWeight, ObjectFit, Stateful, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Selectable, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        tab::Tab,
    },
    div, linear_color_stop, linear_gradient,
    prelude::*,
    px, rgb, transparent_black,
};

use ui_core::snapshot::{Load, Read};
use crate::relations_view::OwnRelationsTab;
use ui_core::actions::ShareMessage;
use ui_kit::{
    gallery::{OpenLightbox, PicturePresentation, VideoCardMenu, VideoCreator},
    ui::{
        self,
        browse::CONTROL_HEIGHT,
        page::{
            list_playback_button, more_button, profile_metric, search_input, segmented_filter,
            thumbnail, underline_tab, underline_tabs,
        },
    },
};

use super::{Content, Mode, Panel, PlaylistPreparation, SpaceEvent, SpaceSubpage, SpaceView, search_label};

const AVATAR_SIZE: f32 = 80.;
const HEADER_PADDING: f32 = 16.;
const IDENTITY_GAP: f32 = 12.;
const NARROW_HEADER_WIDTH: f32 = 520.;

impl Render for SpaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match &self.profile {
            Load::Loading => ui::notice(self.palette, "正在加载用户空间…", None),
            Load::Failed(error) => {
                ui::notice(self.palette, "用户空间加载失败", Some(&error.to_string())).child(
                    Button::new("retry-space")
                        .label("重试")
                        .on_click(cx.listener(|view, _, window, cx| view.activate(window, cx))),
                )
            }
            Load::Ready(profile) => self.profile_page(profile, window, cx),
        };
        div()
            .id("user-space")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(self.layout.inset))
            .pt(px(18.))
            .pb_4()
            .child(div().w_full().max_w(px(self.layout.width)).mx_auto().child(page))
    }
}

impl SpaceView {
    fn profile_page(&self, profile: &Profile, window: &Window, cx: &Context<Self>) -> Div {
        let selected = match &self.panel {
            Panel::Home => Some(SpaceTab::Home),
            Panel::Content(content) => Some(content.tab),
            Panel::Medals(_) | Panel::Account => None,
        };
        let own = self.viewer == Some(profile.uid);
        let about: AnyElement = match &self.panel {
            Panel::Home => self.home(profile, own, cx).into_any_element(),
            Panel::Content(content) => self.content_panel(profile, content, cx).into_any_element(),
            Panel::Medals(medals) => self.medal_panel(medals, cx).into_any_element(),
            Panel::Account => div()
                .children(self.account.as_ref().map(|(view, _)| view.clone()))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(self.header(profile, own, window, cx))
                    .children(self.relations.as_ref().map(|relations| relations.view.clone())),
            )
            .child(
                underline_tabs("space-tabs")
                    .border_b_1()
                    .border_color(self.palette.panel_border())
                    .children(profile.tabs.iter().map(|tab| {
                        let kind = tab.kind;
                        let subpage = SpaceSubpage::for_tab(kind, &tab.sections);
                        underline_tab(
                            ("space-tab", kind as usize),
                            if self.mode == Mode::Mine && kind == SpaceTab::Home {
                                "概览"
                            } else {
                                kind.label()
                            },
                            selected == Some(kind),
                            self.palette,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SpaceEvent::SelectSubpage(subpage.clone()));
                        }))
                    }))
                    .when(self.mode == Mode::Mine && profile.medals_visible, |row| {
                        row.child(
                            underline_tab(
                                "mine-medals",
                                "粉丝勋章",
                                matches!(self.panel, Panel::Medals(_)),
                                self.palette,
                            )
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Medals))
                            })),
                        )
                    })
                    .when(own, |row| {
                        let section = self
                            .account
                            .as_ref()
                            .map(|(account, _)| account.read(cx).section())
                            .unwrap_or_default();
                        let selected = matches!(self.panel, Panel::Account);
                        row.child(
                            underline_tab("own-space-account", "空间管理", selected, self.palette).when(
                                !selected,
                                |tab| {
                                    tab.on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Account(
                                            section,
                                        )));
                                    }))
                                },
                            ),
                        )
                    }),
            )
            .when(self.unavailable_tab, |view| view.child(self.muted("此用户空间未开放该栏目")))
            .children(self.profile_notice.as_ref().map(|error| self.muted(error.to_string())))
            .children(self.later_notice.as_ref().map(|notice| self.muted(notice.clone())))
            .child(about)
    }

    fn mine_header(
        &self,
        profile: &Profile,
        accounts: &gpui_kit::Entity<ui_account::AccountView>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let scale = self.layout.scale;
        let palette = self.palette;
        let summary = accounts
            .read(cx)
            .summary(app_core::accounts::Identity::Saved(profile.uid));
        let balance = |value: Option<app_core::space::account::CoinBalance>| {
            value.map_or_else(|| "—".to_owned(), |value| value.to_string())
        };
        let name = Button::new("mine-account")
            .ghost()
            .px_1()
            .max_w_full()
            .accessibility_label(format!("切换账号 · {}", profile.name))
            .tooltip("切换账号")
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(profile.name.clone()),
            )
            .child(Icon::new(IconName::ChevronDown).size(px(14. * scale)).flex_none());
        let identity = div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .gap_3()
            .child(ui_account::avatar(profile.avatar.as_ref(), px(52. * scale), palette))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().max_w_full().child(ui_account::switcher(
                                accounts.clone(),
                                name,
                                Anchor::TopLeft,
                                gpui_kit::MouseButton::Left,
                                scale,
                                palette,
                            )))
                            .children(profile.level.map(|level| {
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(palette.accent))
                                    .child(format!("LV{level}"))
                            }))
                            .children(ui_account::membership_label(summary).map(|_| {
                                div()
                                    .flex_none()
                                    .rounded_md()
                                    .px_1()
                                    .bg(rgb(palette.info.tint))
                                    .text_color(rgb(palette.info.ink))
                                    .text_xs()
                                    .child("大会员")
                            })),
                    )
                    .child(
                        self.muted(format!(
                            "硬币 {}  ·  B币 {}",
                            balance(summary.and_then(|s| s.coin_balance)),
                            balance(summary.and_then(|s| s.bcoin_balance))
                        ))
                        .pl_1()
                        .truncate(),
                    ),
            );
        let metric = |id: &'static str, label: &'static str, count: Option<u64>| {
            Button::new(id)
                .ghost()
                .h(px(50. * scale))
                .min_w(px(54. * scale))
                .accessibility_label(count.map_or_else(|| label.to_owned(), |n| format!("{label} {n}")))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(self.heading(count.map_or_else(|| "—".to_owned(), ui::abbreviated_count)))
                        .child(self.muted(label).text_xs()),
                )
        };
        let metrics = self.flow().gap_1()
            .child(metric("mine-dynamics", "动态", self.dynamic_count)
                .selected(matches!(&self.panel, Panel::Content(content) if content.tab == SpaceTab::Dynamics))
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Content { tab: SpaceTab::Dynamics, kind: ContentKind::Dynamics }));
                })))
            .children([
                ("mine-following", "关注", profile.following, OwnRelationsTab::Following),
                ("mine-fans", "粉丝", profile.followers, OwnRelationsTab::Fans),
            ].map(|(id, label, count, tab)| metric(id, label, count).on_click(cx.listener(move |_, _, _, cx| cx.emit(SpaceEvent::Relations(tab))))))
            .child(self.header_actions(profile.uid, window, cx));
        self.card()
            .p(px(HEADER_PADDING * scale))
            .flex_row()
            .items_center()
            .gap_2()
            .when(self.layout.width / scale < NARROW_HEADER_WIDTH, |row| {
                row.flex_col().items_stretch()
            })
            .child(identity)
            .child(metrics)
    }

    fn header(&self, profile: &Profile, own: bool, window: &Window, cx: &Context<Self>) -> Div {
        let scale = self.layout.scale;
        if let Some((accounts, _)) = &self.accounts {
            return self.mine_header(profile, accounts, window, cx);
        }
        let narrow = self.layout.width / scale < NARROW_HEADER_WIDTH;
        let metrics = self.header_metrics(profile, window, cx);
        self.card()
            .overflow_hidden()
            .when_some(profile.banner.as_ref(), |card, banner| {
                card.child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(136. * scale))
                        .child(ui::fitted_image(banner, ObjectFit::Cover))
                        .child(div().absolute().left_0().right_0().bottom_0().h(px(36. * scale)).bg(
                            linear_gradient(
                                0.,
                                linear_color_stop(rgb(self.palette.surface).opacity(0.7), 0.),
                                linear_color_stop(transparent_black(), 1.),
                            ),
                        )),
                )
            })
            .child(
                div()
                    .p(px(HEADER_PADDING * scale))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .when(narrow, |row| row.flex_col().items_stretch())
                            .child(self.identity(profile, own, cx))
                            .child(self.header_actions(profile.uid, window, cx)),
                    )
                    .child(
                        metrics.when(!narrow, |row| row.pl(px((AVATAR_SIZE + IDENTITY_GAP) * scale))),
                    ),
            )
    }

    fn header_actions(&self, uid: NonZeroU64, window: &Window, cx: &Context<Self>) -> Div {
        let relations = self.relations.as_ref().map(|relations| &relations.view);
        let weak = relations.map(|view| view.downgrade());
        self.flow()
            .flex_none()
            .gap_1()
            .justify_end()
            .children(relations.and_then(|view| view.read(cx).profile_controls(view, window)))
            .child(more_button("space-profile-menu").dropdown_menu_with_anchor(
                Anchor::TopRight,
                move |menu, window, cx| {
                    let menu = menu.item(
                        ui_kit::ui::feedback::copy_text_item(
                            "分享主页",
                            LinkTarget::user_home(uid).into(),
                        )
                        .icon(IconName::Copy),
                    );
                    if let Some(view) = weak.as_ref().and_then(|view| view.upgrade()) {
                        view.read(cx).profile_menu(menu, &view, window)
                    } else {
                        menu
                    }
                },
            ))
    }

    fn header_metrics(&self, profile: &Profile, window: &Window, cx: &Context<Self>) -> Div {
        let row = self.flow().gap_x_2().gap_y_0();
        let row = if let Some(relations) = &self.relations {
            let view = &relations.view;
            row.children(view.read(cx).profile_metrics(view, window))
        } else {
            row.children(
                [
                    ("space-followings", "关注", profile.following, OwnRelationsTab::Following),
                    ("space-fans", "粉丝", profile.followers, OwnRelationsTab::Fans),
                ]
                .map(|(id, label, count, tab)| {
                    profile_metric(id, label, count, false, self.palette).on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(SpaceEvent::Relations(tab));
                        },
                    ))
                }),
            )
        };
        row.children(profile.medals_visible.then(|| {
            profile_metric(
                "space-medals",
                "粉丝勋章",
                None,
                matches!(self.panel, Panel::Medals(_)),
                self.palette,
            )
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Medals));
            }))
        }))
    }

    fn identity(&self, profile: &Profile, own: bool, cx: &Context<Self>) -> Div {
        let scale = self.layout.scale;
        let uid = profile.uid;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .max_w_full()
            .gap(px(IDENTITY_GAP * scale))
            .items_start()
            .child(
                div()
                    .flex_none()
                    .size(px(AVATAR_SIZE * scale))
                    .rounded_full()
                    .border(px(4. * scale))
                    .border_color(rgb(self.palette.surface))
                    .overflow_hidden()
                    .when(profile.banner.is_some(), |avatar| {
                        avatar.mt(px(-(HEADER_PADDING + AVATAR_SIZE / 2.) * scale))
                    })
                    .child(ui::avatar(profile.avatar.as_ref())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(profile.name.clone()),
                            )
                            .children(profile.level.map(|level| {
                                div()
                                    .flex_none()
                                    .rounded_full()
                                    .px_2()
                                    .py_0p5()
                                    .bg(rgb(self.palette.info.tint))
                                    .text_color(rgb(self.palette.info.ink))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("LV{level}"))
                            }))
                            .children(
                                profile
                                    .live
                                    .as_ref()
                                    .filter(|live| live.online && !own)
                                    .and_then(|live| live_target(live.room))
                                    .map(|target| {
                                        Button::new("space-live-badge")
                                            .small()
                                            .ghost()
                                            .compact()
                                            .flex_none()
                                            .icon(IconName::Radio)
                                            .label("直播中")
                                            .bg(rgb(self.palette.danger.tint))
                                            .text_color(rgb(self.palette.danger.ink))
                                            .tooltip("进入直播间")
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.emit(SpaceEvent::Content(target.clone()));
                                            }))
                                    }),
                            ),
                    )
                    .child(self.flow().gap_y_0().child(ui::feedback::copy_button(
                        format!("copy-space-uid-{uid}"),
                        format!("UID {uid}"),
                        uid.to_string(),
                        {
                            let font = cx.theme().mono_font_family.clone();
                            let muted = rgb(self.palette.muted);
                            move |button| {
                                button
                                    .ghost()
                                    .small()
                                    .px_0()
                                    .max_w_full()
                                    .group("space-uid")
                                    .cursor_pointer()
                                    .font_family(font)
                                    .text_color(muted)
                                    .tooltip(format!("复制 UID {uid}"))
                                    .child(
                                        div()
                                            .id("space-uid-icon")
                                            .flex_none()
                                            .opacity(0.)
                                            .group_hover("space-uid", |icon| icon.opacity(1.))
                                            .child(Icon::new(IconName::Copy).size(px(13. * scale))),
                                    )
                            }
                        },
                    )))
                    .when(!profile.description.trim().is_empty(), |identity| {
                        identity.child(self.muted(profile.description.clone()))
                    }),
            )
    }

    fn home(&self, profile: &Profile, own: bool, cx: &Context<Self>) -> Div {
        let preview_count = if self.mode == Mode::Mine {
            usize::from(self.layout.grid.columns)
        } else {
            4
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .children(self.live_info(profile, own, cx))
            .children(profile.previews.iter().map(|(kind, items)| {
                let kind = *kind;
                let tab = profile
                    .tabs
                    .iter()
                    .find(|tab| tab.sections.contains(&kind))
                    .map_or(SpaceTab::Home, |tab| tab.kind);
                let heading = self.flow().justify_between().child(self.heading(kind.label())).child(
                    Button::new(("space-view-all", kind as usize))
                        .ghost()
                        .label("查看全部")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Content { tab, kind }));
                        })),
                );
                div().flex().flex_col().gap_2().child(heading).child(self.items(
                    tab,
                    kind,
                    &items[..items.len().min(preview_count)],
                    cx,
                ))
            }))
    }

    fn live_info(&self, profile: &Profile, own: bool, cx: &Context<Self>) -> Option<Div> {
        let live = profile.live.as_ref().filter(|_| !own);
        if live.is_none() && profile.reservations.is_empty() {
            return None;
        }
        let scale = self.layout.scale;
        let narrow = self.layout.width / scale < NARROW_HEADER_WIDTH;
        let profile_live = live.map(|live| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_3()
                        .when(narrow, |info| info.flex_col().items_start().gap_1())
                        .child(
                            self.flow().flex_none().child(self.heading("直播间")).child(
                                ui::badge(
                                    self.palette,
                                    if live.online { "直播中" } else { "未开播" },
                                    live.online.then_some(self.palette.danger),
                                    false,
                                )
                                .when(!live.online, |badge| badge.bg(rgb(self.palette.chrome))),
                            ),
                        )
                        .when(!live.title.is_empty(), |info| {
                            info.child(div().min_w_0().line_clamp(2).child(live.title.clone()))
                        }),
                )
                .children(live_target(live.room).map(|target| {
                    Button::new("open-space-live")
                        .ghost()
                        .small()
                        .flex_none()
                        .label("进入直播间")
                        .child(Icon::new(IconName::ExternalLink).size(px(14. * scale)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SpaceEvent::Content(target.clone()));
                        }))
                }))
        });
        Some(self.card().p_3().gap_3().children(profile_live).when(
            !profile.reservations.is_empty(),
            |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when(live.is_some(), |list| {
                            list.border_t_1().border_color(self.palette.panel_border()).pt_3()
                        })
                        .child(self.heading("直播预约"))
                        .children(profile.reservations.iter().enumerate().map(|(index, item)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().line_clamp(2).child(item.title.clone()))
                                        .children(
                                            item.time.as_ref().map(|time| self.muted(time.clone())),
                                        ),
                                )
                                .children(item.url.clone().map(|url| {
                                    Button::new(("space-reservation", index))
                                        .ghost()
                                        .small()
                                        .flex_none()
                                        .label("查看预约")
                                        .child(Icon::new(IconName::ExternalLink).size(px(14. * scale)))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(SpaceEvent::Content(LinkTarget::Page(url.clone())));
                                        }))
                                }))
                        })),
                )
            },
        ))
    }

    fn content_controls(&self, sections: &[ContentKind], content: &Content, cx: &Context<Self>) -> Div {
        let kind = content.kind;
        let tab = content.tab;
        let playlist = content.playlist_scope().map(|tooltip| {
            list_playback_button(
                "space-playback",
                content.playlist_page().is_some(),
                tooltip,
                self.palette,
                cx,
                Self::prepare_playlist,
            )
        });
        if let Some((_, title)) = &content.collection {
            return self
                .flow()
                .child(
                    Button::new("back-space-collections")
                        .ghost()
                        .icon(IconName::ArrowLeft)
                        .label("返回列表")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Content { tab, kind }));
                        })),
                )
                .child(self.heading(title.clone()))
                .children(playlist.map(|button| div().ml_auto().child(button)));
        }
        if tab == SpaceTab::Uploads {
            let sections = sections.to_vec();
            let selected = sections.iter().position(|&section| section == kind);
            let filter = segmented_filter("space-upload-sections")
                .flex_none()
                .children(sections.iter().map(|&section| {
                    Tab::new().label(if section == ContentKind::Collections {
                        "合集与列表"
                    } else {
                        section.label()
                    })
                }))
                .when_some(selected, |filter, index| filter.selected_index(index))
                .on_click(cx.listener(move |_, &index: &usize, _, cx| {
                    let section = sections[index];
                    if kind != section {
                        cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Content { tab, kind: section }));
                    }
                }));

            let searchable = search_label(kind).is_some();
            return self.flow().justify_between().child(filter).when(
                searchable || playlist.is_some(),
                |row| {
                    row.child(
                        self.flow()
                            .ml_auto()
                            .when(searchable, |actions| {
                                actions.child(
                                    search_input(&self.input, cx)
                                        .when(playlist.is_some(), |input| {
                                            Styled::h(input, CONTROL_HEIGHT)
                                        })
                                        .w(px(220. * self.layout.scale))
                                        .flex_none(),
                                )
                            })
                            .children(playlist),
                    )
                },
            );
        }
        if sections.len() > 1 {
            self.flow().children(sections.iter().copied().map(|section| {
                Button::new(("space-section", section as usize))
                    .label(section.label())
                    .selected(section == kind)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SpaceEvent::SelectSubpage(SpaceSubpage::Content { tab, kind: section }));
                    }))
            }))
        } else {
            self.flow()
                .child(self.heading(kind.label()))
                .children(playlist.map(|button| div().ml_auto().child(button)))
        }
    }

    fn content_panel(&self, profile: &Profile, content: &Content, cx: &Context<Self>) -> Div {
        let kind = content.kind;
        let tab = content.tab;
        let entry = profile.tabs.iter().find(|entry| entry.kind == tab);
        let controls = self.content_controls(
            entry.map(|entry| entry.sections.as_slice()).unwrap_or_default(),
            content,
            cx,
        );
        let results = match &content.data {
            Read::Idle | Read::Loading { .. } => ui::notice(self.palette, "正在加载…", None),
            Read::Failed(error) => ui::notice(self.palette, "加载失败", Some(&error.to_string())).child(
                Button::new("retry-space-content")
                    .label("重试")
                    .on_click(cx.listener(|view, _, _, cx| view.load_content(cx))),
            ),
            Read::Ready(page) if page.items.is_empty() => {
                let message = if content.keyword.is_empty() {
                    "暂无内容"
                } else {
                    "没有匹配的内容"
                };
                ui::notice(self.palette, message, None)
            }
            Read::Ready(page) => self.items(tab, kind, &page.items, cx),
        };
        let number = content.cursors.len();
        let next = matches!(&content.data, Read::Ready(page) if page.next.is_some());
        let playlist_notice = match &content.playlist {
            PlaylistPreparation::Idle => None,
            PlaylistPreparation::Loading { .. } => Some(self.muted("正在整理播放列表…")),
            PlaylistPreparation::Failed(error) => Some(self.muted(format!("播放列表加载失败。{error}"))),
            PlaylistPreparation::Empty => Some(self.muted("此列表没有可播放的视频")),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(controls)
            .children(playlist_notice)
            .when(
                tab != SpaceTab::Uploads && content.collection.is_none() && search_label(kind).is_some(),
                |panel| panel.child(search_input(&self.input, cx)),
            )
            .when(kind == ContentKind::Collections && content.collection.is_none(), |panel| {
                let collections = entry.map(|entry| entry.collections.as_slice()).unwrap_or_default();
                if collections.is_empty() {
                    return panel;
                }
                panel.child(self.flow().children(collections.iter().enumerate().map(
                    |(index, (title, id))| {
                        let id = *id;
                        let title = title.clone();
                        Button::new(("space-collection-shortcut", index))
                            .ghost()
                            .label(title.clone())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.select_collection(tab, kind, id, &title, cx)
                            }))
                    },
                )))
            })
            .child(results)
            .when(next || number > 1, |panel| {
                panel.child(
                    self.flow()
                        .justify_center()
                        .child(
                            Button::new("space-prev")
                                .label("上一页")
                                .disabled(number == 1)
                                .on_click(cx.listener(|view, _, _, cx| view.paginate(false, cx))),
                        )
                        .child(self.muted(format!("第 {number} 页")))
                        .child(
                            Button::new("space-next")
                                .label("下一页")
                                .disabled(!next)
                                .on_click(cx.listener(|view, _, _, cx| view.paginate(true, cx))),
                        ),
                )
            })
    }

    fn items(&self, tab: SpaceTab, kind: ContentKind, items: &[ContentItem], cx: &Context<Self>) -> Div {
        let grid = self.layout.grid;
        let cover_height = px((grid.width * 9. / 16.).min(200. * self.layout.scale));
        let now = Utc::now();
        let hover = self.palette.hover_fill();
        let border = rgb(self.palette.input);
        div().child(
            grid.container()
                .id(("space-items", kind as usize))
                .gap_y(px(grid.gap))
                .children(items.iter().enumerate().map(|(index, item)| {
                    let target = item.target.clone();
                    let title = item.title.clone();
                    let clickable = !matches!(target, ItemTarget::None);
                    let collection = matches!(target, ItemTarget::Collection(_));
                    let accent = self.palette.accent;
                    let share = share_card(kind, item);
                    let creator = match (kind, &self.profile) {
                        (ContentKind::Videos | ContentKind::ChargingVideos, Load::Ready(profile)) => {
                            VideoCreator::known(Some(profile.uid), &profile.name)
                        }
                        _ => None,
                    };
                    let video = match &target {
                        ItemTarget::Link(link) => {
                            VideoCardMenu::from_link(link, &title, item.image.as_deref(), creator)
                        }
                        _ => None,
                    };
                    let upload_video = matches!(kind, ContentKind::Videos | ContentKind::ChargingVideos)
                        || (tab == SpaceTab::Uploads
                            && matches!(&target, ItemTarget::Link(LinkTarget::Video(_))));
                    let metadata = item.video_metadata.as_ref().filter(|_| upload_video);
                    let cover = if upload_video {
                        Some(div().relative().w_full().aspect_ratio(16. / 9.).child(
                            div().absolute().inset_0().child(thumbnail(
                                ui::cover(item.image.as_ref(), ObjectFit::Cover),
                                metadata.and_then(|metadata| metadata.duration),
                                None,
                                self.palette,
                            )),
                        ))
                    } else if kind == ContentKind::Favorites {
                        Some(
                            div()
                                .w_full()
                                .h(cover_height)
                                .child(ui::collection_cover(item.image.as_ref(), self.palette)),
                        )
                    } else {
                        item.image.as_ref().map(|image| {
                            div()
                                .w_full()
                                .h(cover_height)
                                .child(ui::cover(Some(image), ObjectFit::Cover))
                        })
                    };
                    let content = div()
                        .id(("space-item-content", index))
                        .children(cover)
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .when(upload_video, |body| body.p_2())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_clamp(2)
                                        .child(title.clone()),
                                )
                                .children(
                                    metadata.and_then(|metadata| self.video_metadata(metadata, now)),
                                )
                                .when(!item.description.is_empty() && !upload_video, |body| {
                                    body.child(self.muted(item.description.clone()).line_clamp(3))
                                }),
                        )
                        .when(clickable, |card| {
                            card.focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .hover(move |card| card.text_color(rgb(accent)))
                                .focus(move |card| card.text_color(rgb(accent)))
                                .on_click(cx.listener(move |view, _, _, cx| match &target {
                                    ItemTarget::Link(target) => {
                                        cx.emit(SpaceEvent::Content(target.clone()))
                                    }
                                    ItemTarget::Collection(id) => {
                                        view.select_collection(tab, kind, *id, &title, cx)
                                    }
                                    ItemTarget::None => {}
                                }))
                        });
                    let content = if share.is_some() || item.dynamic_video.is_some() {
                        self.content_menu(content, share, item.dynamic_video.clone(), cx)
                    } else {
                        VideoCardMenu::bind(content, video)
                    };
                    let colors = if upload_video {
                        self.palette.card_colors()
                    } else {
                        None
                    };
                    let hover = colors.map_or(hover, |(_, hover)| hover);
                    self.card()
                        .id(("space-item", index))
                        .when_some(colors, |card, (fill, _)| {
                            card.bg(fill).border_color(gpui_kit::transparent_black())
                        })
                        .min_w_0()
                        .overflow_hidden()
                        .when(collection, |card| {
                            card.bg(
                                rgb(self.palette.chrome).opacity(0.5 * self.palette.interface_alpha())
                            )
                        })
                        .when(clickable, |card| {
                            card.hover(move |card| card.bg(hover).border_color(border))
                        })
                        .child(content)
                        .when(!item.pictures.is_empty(), |card| {
                            let photos: std::sync::Arc<[_]> = item.pictures.clone().into();
                            let label = if photos.iter().any(|photo| photo.motion.is_some()) {
                                "查看图片 · Live Photo"
                            } else {
                                "查看图片"
                            };
                            card.child(self.flow().px_2().pb_2().child(
                                Button::new("space-open-gallery").ghost().label(label).on_click(
                                    move |_, window, cx| {
                                        OpenLightbox {
                                            pictures: photos.clone(),
                                            index: 0,
                                            presentation: PicturePresentation::Window,
                                        }
                                        .open(window, cx);
                                    },
                                ),
                            ))
                        })
                })),
        )
    }

    fn video_metadata(&self, metadata: &VideoMetadata, now: DateTime<Utc>) -> Option<Div> {
        let VideoMetadata { views, published_at, .. } = *metadata;
        if views.is_none() && published_at.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .whitespace_nowrap()
                .text_size(px(11. * self.layout.scale))
                .text_color(rgb(self.palette.muted))
                .children(views.map(|views| {
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(Icon::new(IconName::Play).size(px(12. * self.layout.scale)))
                        .child(ui::abbreviated_count(views))
                }))
                .when(views.is_some() && published_at.is_some(), |row| row.child("·"))
                .children(published_at.map(|date| crate::relative_date(date, now))),
        )
    }

    fn content_menu(
        &self,
        card: Stateful<Div>,
        share: Option<ShareCard>,
        video: Option<VideoId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.weak_entity();
        let busy = self.later_request.is_some();
        card.focusable()
            .tab_stop(true)
            .context_menu(move |menu, _, _| {
                menu.when_some(share.as_ref(), |menu, share| {
                    menu.menu("分享至站内私信", Box::new(ShareMessage(share.clone())))
                })
                .when_some(video.as_ref(), |menu, video| {
                    let view = view.clone();
                    let video = video.clone();
                    menu.item(PopupMenuItem::new("加入稍后再看").disabled(busy).on_click(
                        move |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.add_watch_later(video.clone(), window, cx);
                            });
                        },
                    ))
                })
            })
            .into_any_element()
    }

    fn medal_panel(&self, medals: &Read<Vec<Medal>>, cx: &Context<Self>) -> Div {
        let list = match medals {
            Read::Idle | Read::Loading { .. } => ui::notice(self.palette, "正在加载粉丝勋章…", None),
            Read::Failed(error) => {
                ui::notice(self.palette, "粉丝勋章加载失败", Some(&error.to_string())).child(
                    Button::new("retry-space-medals")
                        .label("重试")
                        .on_click(cx.listener(|view, _, _, cx| view.load_medals(cx))),
                )
            }
            Read::Ready(medals) if medals.is_empty() => ui::notice(self.palette, "暂无粉丝勋章", None),
            Read::Ready(medals) => {
                self.flow().children(medals.iter().enumerate().map(|(index, medal)| {
                    let named = format!("{} · {} 级", medal.name, medal.level);
                    let badge = Button::new(("space-medal", index))
                        .label(named)
                        .disabled(medal.user.is_none());
                    match medal.user {
                        Some(uid) => badge
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SpaceEvent::Profile(uid)))),
                        None => badge,
                    }
                }))
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.heading("粉丝勋章"))
            .child(list)
    }

    fn card(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(self.palette.panel_border())
            .bg(self.palette.surface_fill())
    }

    fn flow(&self) -> Div {
        div().flex().flex_wrap().items_center().gap_2()
    }

    fn heading(&self, text: impl Into<gpui_kit::SharedString>) -> Div {
        div().font_weight(FontWeight::SEMIBOLD).child(text.into())
    }

    fn muted(&self, text: impl Into<gpui_kit::SharedString>) -> Div {
        ui::caption(self.palette).text_sm().child(text.into())
    }
}

fn live_target(room: NonZeroU64) -> Option<LinkTarget> {
    LinkTarget::parse(&format!("https://live.bilibili.com/{room}"))
}

fn share_card(kind: ContentKind, item: &ContentItem) -> Option<ShareCard> {
    let ItemTarget::Link(LinkTarget::Page(url)) = &item.target else {
        return None;
    };
    if !matches!(
        kind,
        ContentKind::Dynamics | ContentKind::Articles | ContentKind::ArticleCollections
    ) {
        return None;
    }
    let source = match CommentSource::from_url(url)? {
        CommentSource::Article(id) => ShareSource::Article(id),
        CommentSource::Dynamic(_) => item.article_id.map_or(ShareSource::Dynamic, ShareSource::Article),
        _ => return None,
    };
    Some(ShareCard {
        title: item.title.clone(),
        description: item.description.clone(),
        cover: item.image.clone(),
        url: url.to_string(),
        source,
    })
}
