mod connections;

use std::num::NonZeroU64;

use chrono::{DateTime, Local};
use gpui_kit::{
    Context, Div, ElementId, Entity, FontWeight, Stateful, Window,
    accesskit::Role,
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::Input,
        menu::{PopupMenu, PopupMenuItem},
    },
    div,
    prelude::*,
    px, rgb,
};

use app_core::space::relations::{
    FollowGroup, FollowOrder, GroupId, RelationEdit, RelationUser, RelationshipChange, ReportContent,
    ReportReason,
};

use ui_core::snapshot::Read;
use ui_kit::{
    ui::{
        self,
        page::{
            PaginationTrigger, RowActions, empty_state, icon_button, interactive_row,
            on_list_near_bottom, banner_metric,
        },
    },
};

use super::{
    Editor, Following, Panel, Presentation, RelationsEvent, RelationsView,
    feed::{FeedLoad, FeedRequest},
};

#[derive(PartialEq, Eq)]
enum EditorLocation {
    Profile,
    Connections,
    Groups,
    Group(GroupId),
    User(NonZeroU64),
}

impl Render for RelationsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.presentation {
            Presentation::Blacklist => {
                return column()
                    .when(!self.selection.is_active(), |body| body.children(self.feedback()))
                    .child(self.render_feed(Panel::Blacklist, window, cx));
            }
            Presentation::Connections(scroll) => {
                return self.connections_page(scroll, window, cx);
            }
            Presentation::Profile => {}
        }
        let status = self.profile_status(cx);
        let editor = self.editor_at(EditorLocation::Profile, cx);
        let feedback = self.editor.is_none().then(|| self.feedback()).flatten();
        let panel = self.panel.map(|panel| self.render_panel(panel, cx));
        column()
            .when(
                status.is_some() || editor.is_some() || feedback.is_some() || panel.is_some(),
                |body| body.mt_3(),
            )
            .children(status)
            .children(editor)
            .children(feedback)
            .children(panel)
    }
}

impl RelationsView {
    fn group_load_error(&self, cx: &Context<Self>) -> Option<Div> {
        let Read::Failed(error) = &self.groups else {
            return None;
        };
        Some(row().child(self.muted(&error.to_string())).child(self.action(
            "retry-following-groups",
            "重试分组",
            false,
            cx,
            |view, _, cx| {
                view.load_groups(cx);
            },
        )))
    }

    fn action(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        primary: bool,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        self.control(id, label, primary, true, cx, run)
    }

    fn control(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        primary: bool,
        enabled: bool,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let button = ui::button(id, label, primary);
        if enabled && !self.editing {
            button.on_click(cx.listener(move |view, _, window, cx| run(view, window, cx)))
        } else {
            button.disabled(true)
        }
    }

    fn muted(&self, message: &str) -> Div {
        div()
            .text_sm()
            .text_color(rgb(self.palette.muted))
            .child(message.to_owned())
    }

    pub(crate) fn profile_metrics(
        &self,
        entity: &Entity<Self>,
        window: &Window,
        scale: f32,
        cx: &gpui_kit::App,
    ) -> impl Iterator<Item = Button> {
        [
            (Panel::Following, "space-followings", "关注", self.counts.0),
            (Panel::Fans, "space-fans", "粉丝", self.counts.1),
            (Panel::Mutual, "space-mutual", "共同关注", None),
        ]
        .into_iter()
        .filter(|(panel, _, _, _)| *panel != Panel::Mutual || (self.viewer.is_some() && !self.is_own()))
        .map(move |(panel, id, label, count)| {
            banner_metric(id, label, count, scale, cx)
                .disabled(self.editing)
                .on_click(window.listener_for(entity, move |view, _, _, cx| {
                    view.select_panel(panel, cx);
                }))
        })
    }

    pub(crate) fn profile_controls(&self, entity: &Entity<Self>, window: &Window) -> Option<Div> {
        self.viewer.filter(|_| !self.is_own())?;
        use RelationshipChange::{Follow, Unfollow};
        let follow = match &self.status {
            Read::Ready(status) if status.relationship.blocked() => None,
            Read::Ready(status) if status.relationship.follows() => Some(
                Button::new("space-unfollow")
                    .small()
                    .outline()
                    .label("取消关注")
                    .disabled(self.editing)
                    .on_click(window.listener_for(entity, |view, _, window, cx| {
                        view.change_relationship("取消关注", Unfollow, window, cx);
                    })),
            ),
            Read::Ready(_) => Some(
                Button::new("space-follow")
                    .small()
                    .primary()
                    .icon(IconName::Plus)
                    .label("关注")
                    .disabled(self.editing)
                    .on_click(window.listener_for(entity, |view, _, window, cx| {
                        view.change_relationship("关注", Follow, window, cx);
                    })),
            ),
            _ => None,
        };
        Some(
            row().gap_1().children(follow).child(
                Button::new("space-message")
                    .small()
                    .outline()
                    .label("私信")
                    .disabled(self.editing)
                    .on_click(window.listener_for(entity, |view, _, window, cx| {
                        window.dispatch_action(
                            Box::new(ui_core::actions::MessageUser(view.uid, view.name.clone())),
                            cx,
                        );
                    })),
            ),
        )
    }

    pub(crate) fn profile_menu(
        &self,
        mut menu: PopupMenu,
        entity: &Entity<Self>,
        window: &Window,
    ) -> PopupMenu {
        use RelationshipChange::{Block, RemoveFan, Unblock};

        let disabled = self.editing;
        let list_item = |panel, label| {
            PopupMenuItem::new(label)
                .checked(self.panel == Some(panel))
                .disabled(disabled)
                .on_click(window.listener_for(entity, move |view, _, _, cx| {
                    view.select_panel(panel, cx);
                }))
        };
        if self.is_own() {
            return menu
                .separator()
                .item(list_item(Panel::Blacklist, "平台黑名单"))
                .item(list_item(Panel::Hidden, "本地屏蔽名单"));
        }

        let relationship_item = |label, change| {
            PopupMenuItem::new(label)
                .disabled(disabled)
                .on_click(window.listener_for(entity, move |view, _, window, cx| {
                    view.change_relationship(label, change, window, cx);
                }))
        };
        if let Read::Ready(status) = &self.status {
            let relation = &status.relationship;
            if !relation.blocked() && relation.follows() {
                let special = relation.special();
                menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(if special {
                            "移除特别关注"
                        } else {
                            "加入特别关注"
                        })
                        .disabled(disabled)
                        .on_click(window.listener_for(
                            entity,
                            move |view, _, window, cx| {
                                view.run_edit(RelationEdit::Special(view.uid, !special), window, cx);
                            },
                        )),
                    )
                    .item(PopupMenuItem::new("设置分组").disabled(disabled).on_click(
                        window.listener_for(entity, |view, _, _, cx| {
                            view.open_assignment(view.uid, view.name.clone(), cx);
                        }),
                    ))
                    .item(PopupMenuItem::new("关注时间").disabled(disabled).on_click(
                        window.listener_for(entity, |view, _, _, cx| {
                            view.open_editor(Editor::FollowTime, cx);
                        }),
                    ));
            }
        }

        menu = menu.separator();
        if let Read::Ready(status) = &self.status {
            menu = menu.item(if status.relationship.blocked() {
                relationship_item("解除拉黑", Unblock)
            } else {
                relationship_item("拉黑", Block).danger()
            });
            if matches!(status.followed_by, Ok(true)) {
                menu = menu.item(relationship_item("移除粉丝", RemoveFan));
            }
        }
        let hidden = self.has_hidden(self.uid);
        menu = menu.item(
            PopupMenuItem::new(if hidden {
                "解除本地屏蔽"
            } else {
                "本地屏蔽"
            })
            .disabled(disabled)
            .on_click(window.listener_for(entity, move |view, _, window, cx| {
                let name = view.name.clone();
                view.set_hidden(view.uid, &name, !hidden, window, cx);
            })),
        );
        if self.viewer.is_some() {
            menu.item(
                PopupMenuItem::new("举报")
                    .disabled(disabled)
                    .on_click(window.listener_for(entity, |view, _, _, cx| {
                        view.open_editor(
                            Editor::Report { content: Default::default(), reason: None },
                            cx,
                        );
                    })),
            )
        } else {
            menu.item(list_item(Panel::Hidden, "本地屏蔽名单"))
        }
    }

    fn profile_status(&self, cx: &Context<Self>) -> Option<Div> {
        self.viewer.filter(|_| !self.is_own())?;
        let retry = |id, label| self.action(id, label, false, cx, |view, _, cx| view.load_status(cx));
        match &self.status {
            Read::Idle | Read::Loading { .. } => Some(self.muted("正在读取关注关系…")),
            Read::Failed(error) => Some(
                row()
                    .child(self.muted(&error.to_string()))
                    .child(retry("space-retry-status", "重试关注关系")),
            ),
            Read::Ready(status) => status.followed_by.as_ref().err().map(|error| {
                row()
                    .child(self.muted(&format!("粉丝关系：{error}")))
                    .child(retry("space-retry-inbound", "重试"))
            }),
        }
    }

    fn render_panel(&self, panel: Panel, cx: &Context<Self>) -> Div {
        let body = self.boxed();
        if panel == Panel::Hidden {
            return body.child(self.hidden_users(cx));
        }
        body.when(panel == Panel::Following && self.is_own(), |body| {
            body.child(self.following_controls(cx))
        })
        .when(self.managing_groups && panel == Panel::Following, |body| {
            body.child(self.group_management(cx))
        })
        .child(self.render_list(panel, cx))
    }

    fn following_controls(&self, cx: &Context<Self>) -> Div {
        let search = row()
            .child(
                div()
                    .w(px(220.))
                    .max_w_full()
                    .child(Input::new(&self.search_input).cleanable(true)),
            )
            .child(self.action("space-search-following", "搜索", false, cx, |view, _, cx| {
                view.search_following(cx)
            }))
            .child(self.action(
                "space-manage-groups",
                "管理分组",
                self.managing_groups,
                cx,
                |view, _, cx| view.toggle_group_management(cx),
            ));
        let filters = row().child(self.action(
            "space-following-all",
            "全部关注",
            matches!(self.following, Following::All),
            cx,
            |view, window, cx| {
                view.search_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                view.set_following(Following::All, cx);
            },
        ));
        let filters = match &self.groups {
            Read::Ready(groups) => filters.children(groups.iter().enumerate().map(|(index, group)| {
                let id = group.id;
                self.action(
                    ("space-group-tab", index),
                    &format!("{} {}", group.name, group.count),
                    matches!(self.following, Following::Group(selected) if selected == id),
                    cx,
                    move |view, _, cx| view.set_following(Following::Group(id), cx),
                )
            })),
            Read::Failed(error) => filters.child(self.muted(&error.to_string())).child(self.action(
                "space-retry-groups",
                "重试分组",
                false,
                cx,
                |view, _, cx| view.load_groups(cx),
            )),
            _ => filters.child(self.muted("正在读取分组…")),
        };
        let ordering = row().children(
            [(FollowOrder::Recent, "最近关注"), (FollowOrder::Frequent, "最常访问")]
                .into_iter()
                .map(|(order, label)| {
                    self.action(label, label, self.order == order, cx, move |view, _, cx| {
                        view.change_order(order, cx);
                    })
                }),
        );
        let controls = column().child(search).child(filters);
        match &self.following {
            Following::Search(name) => controls.child(self.muted(&format!("“{name}”的搜索结果"))),
            _ => controls.child(ordering),
        }
    }

    fn group_management(&self, cx: &Context<Self>) -> Div {
        let panel = self
            .boxed()
            .child(row().child(self.action(
                "space-create-group",
                "新建分组",
                true,
                cx,
                |view, window, cx| view.edit_name(None, "", window, cx),
            )))
            .children(self.editor_at(EditorLocation::Groups, cx));
        let Read::Ready(groups) = &self.groups else {
            return panel;
        };
        let groups: Vec<_> = groups.iter().filter(|group| group.id.is_custom()).collect();
        panel.children(groups.iter().enumerate().map(|(index, group)| {
            let id = group.id;
            let name = group.name.clone();
            let remove_name = name.clone();
            let busy = self.editing;
            let moves = [
                ("上移", IconName::ArrowUp, index.checked_sub(1)),
                ("下移", IconName::ArrowDown, (index + 1 < groups.len()).then_some(index + 1)),
            ];
            let actions = RowActions::default()
                .children(moves.map(|(label, icon, destination)| {
                    let mut order: Vec<_> = groups.iter().map(|group| group.id).collect();
                    if let Some(destination) = destination {
                        order.swap(index, destination);
                    }
                    icon_button((label, index), icon, label)
                        .disabled(destination.is_none() || busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.run_edit(RelationEdit::SortGroups(order.clone()), window, cx);
                        }))
                }))
                .child(
                    icon_button(("space-rename-group", index), IconName::Pencil, "重命名")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.edit_name(Some(id), &name, window, cx);
                        })),
                )
                .child(
                    icon_button(("space-delete-group", index), IconName::Trash, "删除分组")
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.open_editor(
                                Editor::Confirm {
                                    action: "删除分组",
                                    subject: remove_name.clone(),
                                    change: RelationEdit::DeleteGroup(id),
                                },
                                cx,
                            );
                        })),
                );
            column()
                .child(
                    interactive_row(("space-group", index), self.palette)
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_ellipsis()
                                .overflow_hidden()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(group.name.clone()),
                        )
                        .child(actions),
                )
                .children(self.editor_at(EditorLocation::Group(id), cx))
        }))
    }

    fn render_feed(&self, panel: Panel, window: &Window, cx: &Context<Self>) -> Div {
        let Some(feed) = &self.feed else {
            return div();
        };
        let count = feed.users.len() + feed.unfollowed.len();
        let mut body = column().when(count > 0, |body| {
            body.child(self.user_card_grid(panel, feed, count, window, cx))
        });
        if !self.editing
            && let Some(request) = feed.next_request()
        {
            let scope = feed.scope.clone();
            let view = cx.weak_entity();
            body = on_list_near_bottom(
                body,
                PaginationTrigger::HalfViewportBeforeBottom,
                px(0.),
                move |cx| {
                    let _ = view.update(cx, |view, cx| view.append_relation_feed(&scope, request, cx));
                },
            );
        }
        match &feed.load {
            FeedLoad::Loading { request: FeedRequest::Append(_), .. } => {
                body.child(self.muted("正在加载更多…"))
            }
            FeedLoad::Loading { .. } if count == 0 => body.child(self.muted("正在读取列表…")),
            FeedLoad::Failed { error, .. } => {
                body.child(row().child(self.muted(&error.to_string())).child(self.action(
                    "retry-relation-feed",
                    "重试",
                    false,
                    cx,
                    |view, _, cx| view.retry_relation_feed(cx),
                )))
            }
            FeedLoad::Idle if count == 0 && feed.loaded() && feed.next_request().is_none() => {
                body.child(self.empty_list(panel))
            }
            _ => body,
        }
    }

    fn render_list(&self, panel: Panel, cx: &Context<Self>) -> Div {
        let Some(list) = &self.listing else {
            return div();
        };
        let page = list.page.get();
        let previous = NonZeroU64::new(page - 1);
        let next = list.page.saturating_add(1);
        match &list.data {
            Read::Idle | Read::Loading { .. } => self.muted("正在读取列表…"),
            Read::Failed(error) => column().child(self.muted(&error.to_string())).child(
                row()
                    .children(previous.map(|page| self.page_button("上一页", page, cx)))
                    .child(self.action("space-retry-list", "重试", false, cx, |view, _, cx| {
                        view.load_page(view.current_page(), cx);
                    })),
            ),
            Read::Ready(list) => column()
                .when(list.users.is_empty(), |body| body.child(self.empty_list(panel)))
                .children(list.users.iter().map(|user| self.list_user(panel, user, cx)))
                .when(page > 1 || list.has_more, |body| {
                    body.child(
                        row()
                            .children(previous.map(|page| self.page_button("上一页", page, cx)))
                            .child(self.muted(&format!("第 {page} 页")))
                            .children(list.has_more.then(|| self.page_button("下一页", next, cx))),
                    )
                }),
        }
    }

    fn empty_list(&self, panel: Panel) -> Div {
        match self.presentation {
            Presentation::Profile => self.muted("此列表暂无用户。"),
            Presentation::Blacklist => {
                empty_state(IconName::Shield, "平台黑名单为空", None, self.palette)
            }
            Presentation::Connections(_) => {
                let title = match (&self.following, panel) {
                    (_, Panel::Fans) if self.connections.mutual_only => "暂无互相关注的粉丝",
                    (_, Panel::Fans) => "暂无粉丝",
                    (Following::Search(_), _) => "没有匹配的关注",
                    (Following::Quiet, _) => "暂无悄悄关注",
                    (Following::Group(_), _) => "此分组暂无用户",
                    _ => "暂无关注",
                };
                empty_state(IconName::Users, title, None, self.palette)
            }
        }
    }

    fn page_button(&self, label: &'static str, page: NonZeroU64, cx: &Context<Self>) -> Button {
        self.action(label, label, false, cx, move |view, _, cx| {
            view.go_to_page(page, cx);
        })
    }

    fn list_user(&self, panel: Panel, user: &RelationUser, cx: &Context<Self>) -> Div {
        let uid = user.uid;
        let name = user.name.clone();
        let compact = !matches!(self.presentation, Presentation::Profile);
        let entry = if compact {
            interactive_row(("relation-user", uid.get()), self.palette)
                .min_w_0()
                .flex()
                .items_center()
                .gap_3()
                .p_2()
        } else {
            row().id(("relation-user", uid.get()))
        };
        let entry = entry
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .rounded_full()
                    .overflow_hidden()
                    .child(ui::avatar(user.avatar.as_ref())),
            )
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_0()
                    .items_start()
                    .child(self.user_link(uid, &user.name, cx))
                    .children(
                        user.signature
                            .as_ref()
                            .map(|signature| self.muted(signature).line_clamp(1).text_ellipsis()),
                    ),
            );
        let action = |id, icon, label| {
            let button = if compact {
                icon_button((id, uid.get()), icon, label)
            } else {
                ui::button((id, uid.get()), label, false)
            };
            button.disabled(self.editing)
        };
        let actions = match panel {
            Panel::Following if self.is_own() => Some(
                action("space-assign-user", IconName::FolderCog, "设置分组").on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.open_assignment(uid, name.clone(), cx);
                    },
                )),
            ),
            Panel::Fans if self.is_own() => Some(
                action("space-remove-fan-user", IconName::UserRoundMinus, "移除粉丝").on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.open_editor(
                            Editor::Confirm {
                                action: "移除粉丝",
                                subject: name.clone(),
                                change: RelationEdit::Relationship(uid, RelationshipChange::RemoveFan),
                            },
                            cx,
                        );
                    }),
                ),
            ),
            Panel::Blacklist => {
                Some(action("space-unblock-user", IconName::ShieldOff, "解除拉黑").on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.open_editor(
                            Editor::Confirm {
                                action: "解除拉黑",
                                subject: name.clone(),
                                change: RelationEdit::Relationship(uid, RelationshipChange::Unblock),
                            },
                            cx,
                        );
                    }),
                ))
            }
            _ => None,
        };
        column()
            .child(entry.when_some(actions, |entry, action| {
                if compact {
                    entry.child(RowActions::default().child(action))
                } else {
                    entry.child(action)
                }
            }))
            .children(self.editor_at(EditorLocation::User(uid), cx))
    }

    fn hidden_users(&self, cx: &Context<Self>) -> Div {
        match &self.hidden {
            Ok(users) if users.is_empty() => self.muted("本地屏蔽名单为空。"),
            Ok(users) => column().children(users.iter().map(|user| {
                let uid = user.uid;
                row().child(self.user_link(uid, &user.label(), cx)).child(self.action(
                    ("space-unhide-user", uid.get()),
                    "解除本地屏蔽",
                    false,
                    cx,
                    move |view, window, cx| view.set_hidden(uid, "", false, window, cx),
                ))
            })),
            Err(error) => self.muted(error),
        }
    }

    fn user_link(&self, uid: NonZeroU64, name: &str, cx: &Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let ink = if matches!(self.presentation, Presentation::Profile) {
            palette.accent
        } else {
            palette.ink
        };
        div()
            .id(("space-relation-user", uid.get()))
            .role(Role::Link)
            .max_w_full()
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .text_color(rgb(ink))
            .font_weight(FontWeight::SEMIBOLD)
            .hover(move |style| style.underline().text_color(rgb(palette.accent)))
            .focus_visible(move |style| style.underline().text_color(rgb(palette.accent)))
            .child(div().text_ellipsis().overflow_hidden().child(name.to_owned()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RelationsEvent::OpenSpace(uid))))
    }

    fn editor_at(&self, location: EditorLocation, cx: &Context<Self>) -> Option<Div> {
        let editor = self.editor.as_ref()?;
        let anchor = match editor {
            Editor::GroupName(None) if matches!(self.presentation, Presentation::Connections(_)) => {
                EditorLocation::Connections
            }
            Editor::GroupName(None) => EditorLocation::Groups,
            Editor::GroupName(Some(group))
            | Editor::Confirm { change: RelationEdit::DeleteGroup(group), .. } => {
                EditorLocation::Group(*group)
            }
            Editor::Assign { uid, .. }
            | Editor::Confirm { change: RelationEdit::Relationship(uid, _), .. }
                if *uid != self.uid =>
            {
                EditorLocation::User(*uid)
            }
            _ => EditorLocation::Profile,
        };
        (anchor == location).then(|| self.render_editor(editor, cx).children(self.feedback()))
    }

    fn feedback(&self) -> Option<Div> {
        if let Some(count) = self.batch_size {
            Some(self.muted(&format!("正在排队提交 {count} 项操作…")))
        } else if self.editing {
            Some(self.muted("正在提交操作…"))
        } else {
            self.notice.as_ref().map(|notice| self.muted(notice))
        }
    }

    fn render_editor(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        let panel = self.boxed();
        let cancel = self.action("space-relation-cancel", "取消", false, cx, |view, _, cx| {
            view.close_editor(cx)
        });
        match editor {
            Editor::GroupName(group) => panel
                .child(title(if group.is_some() {
                    "重命名分组"
                } else {
                    "新建分组"
                }))
                .child(self.group_name_form(cx, cancel)),
            Editor::Assign { uid, name, choices } => {
                let uid = *uid;
                let content = match (choices, &self.groups) {
                    (Read::Ready(choices), Read::Ready(groups)) => {
                        let enabled =
                            choices.iter().all(|id| groups.iter().any(|group| group.id == *id));
                        column()
                            .child(row().children(
                                groups.iter().enumerate().filter(|(_, group)| group.id.is_custom()).map(
                                    |(index, group)| {
                                        self.assign_option(index, group, choices.contains(&group.id), cx)
                                    },
                                ),
                            ))
                            .when(choices.is_empty(), |body| {
                                body.child(self.muted("将保存至默认分组。"))
                            })
                            .when(!enabled, |body| {
                                body.child(self.muted("分组已变更，请重新打开设置。"))
                            })
                            .child(
                                row()
                                    .child(self.control(
                                        "space-save-assignment",
                                        "保存分组",
                                        true,
                                        enabled,
                                        cx,
                                        move |view, window, cx| {
                                            if let Some(Editor::Assign {
                                                choices: Read::Ready(choices),
                                                ..
                                            }) = &view.editor
                                            {
                                                view.run_edit(
                                                    RelationEdit::AssignGroups(uid, choices.clone()),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        },
                                    ))
                                    .child(cancel),
                            )
                    }
                    (Read::Failed(error), _) | (_, Read::Failed(error)) => column()
                        .child(self.muted(&error.to_string()))
                        .child(row().child(cancel)),
                    _ => column()
                        .child(self.muted("正在读取关注分组…"))
                        .child(row().child(cancel)),
                };
                panel.child(title(&format!("设置 {name} 的关注分组"))).child(content)
            }
            Editor::Report { content, reason } => panel
                .child(title(&format!("举报 {}", self.name)))
                .child(self.muted("举报内容（必选，可多选）"))
                .child(row().children(ReportContent::ALL.into_iter().map(|choice| {
                    self.action(
                        choice.label(),
                        choice.label(),
                        content.contains(&choice),
                        cx,
                        move |view, _, cx| {
                            if let Some(Editor::Report { content, .. }) = &mut view.editor {
                                if !content.remove(&choice) {
                                    content.insert(choice);
                                }
                                cx.notify();
                            }
                        },
                    )
                })))
                .child(self.muted("举报理由（可选）"))
                .child(row().children(ReportReason::ALL.into_iter().map(|choice| {
                    self.action(
                        choice.label(),
                        choice.label(),
                        *reason == Some(choice),
                        cx,
                        move |view, _, cx| {
                            if let Some(Editor::Report { reason, .. }) = &mut view.editor {
                                *reason = (*reason != Some(choice)).then_some(choice);
                                cx.notify();
                            }
                        },
                    )
                })))
                .child(
                    row()
                        .when(!self.has_hidden(self.uid), |row| {
                            row.child(self.action(
                                "space-report-hide",
                                "本地屏蔽",
                                false,
                                cx,
                                |view, window, cx| {
                                    let name = view.name.clone();
                                    view.set_hidden(view.uid, &name, true, window, cx);
                                    if view.has_hidden(view.uid) {
                                        view.close_editor(cx);
                                    }
                                },
                            ))
                        })
                        .child(self.control(
                            "space-save-report",
                            "提交举报",
                            true,
                            !content.is_empty(),
                            cx,
                            |view, window, cx| {
                                if let Some(Editor::Report { content, reason }) = &view.editor {
                                    view.run_edit(
                                        RelationEdit::Report {
                                            target: view.uid,
                                            content: content.clone(),
                                            reason: *reason,
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            },
                        ))
                        .child(cancel),
                ),
            Editor::Confirm { action, subject, .. } => panel
                .child(title(&format!("确认{action}")))
                .child(self.muted(subject))
                .child(
                    row()
                        .child(self.action(
                            "space-confirm-relation",
                            "确认",
                            true,
                            cx,
                            |view, window, cx| {
                                if let Some(Editor::Confirm { change, .. }) = &view.editor {
                                    view.run_edit(change.clone(), window, cx);
                                }
                            },
                        ))
                        .child(cancel),
                ),
            Editor::FollowTime => {
                let time = match &self.status {
                    Read::Ready(status) => status.relationship.followed_at.filter(|value| *value > 0),
                    _ => None,
                };
                let label = time
                    .and_then(|time| DateTime::from_timestamp(time, 0))
                    .map(|time| time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string());
                panel
                    .child(title("关注时间"))
                    .child(self.muted(label.as_deref().unwrap_or("哔哩哔哩未返回关注时间。")))
                    .child(row().child(self.action(
                        "space-close-follow-time",
                        "关闭",
                        false,
                        cx,
                        |view, _, cx| view.close_editor(cx),
                    )))
            }
        }
    }

    fn group_name_form(&self, cx: &Context<Self>, cancel: Button) -> Div {
        row()
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .max_w(px(250.))
                    .child(Input::new(&self.name_input).small()),
            )
            .child(self.action("space-save-group-name", "保存", true, cx, |view, window, cx| {
                view.save_group_name(window, cx);
            }))
            .child(cancel)
    }

    fn assign_option(
        &self,
        index: usize,
        group: &FollowGroup,
        selected: bool,
        cx: &Context<Self>,
    ) -> Button {
        let id = group.id;
        self.action(
            ("space-assign-option", index),
            &group.name,
            selected,
            cx,
            move |view, _, cx| {
                if let Some(Editor::Assign { choices: Read::Ready(choices), .. }) = &mut view.editor {
                    if !choices.remove(&id) {
                        choices.insert(id);
                    }
                    cx.notify();
                }
            },
        )
    }

    fn boxed(&self) -> Div {
        column()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(self.palette.panel_border())
            .bg(self.palette.surface_fill())
    }
}

fn column() -> Div {
    div().min_w_0().flex().flex_col().gap_2()
}

fn row() -> Div {
    div().min_w_0().flex().flex_wrap().items_center().gap_2()
}

fn title(label: &str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(label.to_owned())
}
