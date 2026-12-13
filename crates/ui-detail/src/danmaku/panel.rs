use std::{cell::Cell, sync::Arc, time::Duration};

use app_core::danmaku::{Action, ActionResult, Danmaku, Mode, UserHash, segment_index};
use gpui_kit::{
    App, Bounds, BoxShadow, ClipboardItem, Context, Div, ElementId, Entity, MouseButton, Pixels,
    ScrollStrategy, UniformListScrollHandle, WeakEntity, Window,
    base::input::InputState,
    black,
    component::{
        Disableable, Icon, Selectable, Sizable, WindowExt,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::Input,
        menu::{ContextMenuExt, PopupMenuItem},
    },
    div, point,
    prelude::*,
    px, rgb, uniform_list, white,
};

use super::{DanmakuPreferences, Fetch, Id, SegmentRequest};
use ui_core::snapshot::Load;
use crate::{
    DetailView, Phase, Playback, Progress,
    chrome::{ControlLayout, ControlPanel},
    episodes::SidebarTab,
    timestamp,
};
use ui_core::shortcuts::{Shortcut, SidebarCommand};
use ui_kit::ui::{
    self, ConfirmAction,
    player::{
        self, SIDEBAR_COLUMN_GAP, SIDEBAR_ROW_HEIGHT,
        danmaku::HOVER_HEIGHT,
        sidebar_tool_button, sidebar_toolbar,
        compose::{FLOATING_GAP, FLOATING_HEIGHT, ToolbarEditor},
    },
    scroll_latch::ScrollFrame,
};

const REPORT_REASONS: [(i32, &str); 13] = [
    (1, "违法违禁"),
    (2, "色情低俗"),
    (3, "赌博诈骗"),
    (4, "人身攻击"),
    (5, "侵犯隐私"),
    (6, "垃圾广告"),
    (7, "引战"),
    (8, "剧透"),
    (9, "恶意刷屏"),
    (10, "视频无关"),
    (12, "青少年不良信息"),
    (13, "违法信息外链"),
    (11, "其他"),
];

const HOVER_BUTTON_HEIGHT: Pixels = px(24.);
const INACTIVE_OPACITY: f32 = 0.74;

#[derive(Clone, Copy)]
enum BlockContent {
    Exact,
    Keyword,
}

impl BlockContent {
    fn label(self) -> &'static str {
        match self {
            Self::Exact => "在当前分 P 屏蔽相同内容",
            Self::Keyword => "全局屏蔽包含此内容的弹幕",
        }
    }
}

pub(super) struct List {
    page: u64,
    selected: Option<Id>,
    report: Option<Report>,
    initial_row: PageEdge,
    sidebar_scroll: UniformListScrollHandle,
    revealed: Cell<Option<(Id, usize)>>,
}

#[derive(Clone, Copy)]
enum PageEdge {
    First,
    Last,
}

impl List {
    fn keyboard_index(&self, rows: &[Danmaku]) -> Option<usize> {
        self.selected
            .and_then(|id| rows.iter().position(|row| row.id == id))
            .or_else(|| match self.initial_row {
                PageEdge::First => (!rows.is_empty()).then_some(0),
                PageEdge::Last => rows.len().checked_sub(1),
            })
    }
}

enum ListSurface<'a> {
    Popover,
    Sidebar { focused: bool, frame: &'a ScrollFrame<ElementId> },
}

struct Report {
    reason: Option<i32>,
    detail: Entity<InputState>,
}

pub(super) fn panel_button(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
) -> Button {
    Button::new(id).label(label).small().ghost()
}

impl DetailView {
    pub(crate) fn danmaku_toolbar(
        &self,
        width: f32,
        layout: ControlLayout,
        fullscreen: bool,
        boundary: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if layout == ControlLayout::CompactQueue
            && let Some(trigger) = self.danmaku_compose_button("chat-lines", cx)
        {
            return div()
                .flex_none()
                .child(self.floating_danmaku_editor(trigger, width, window, cx));
        }
        let enabled = self.danmaku.prefs.enabled;
        let toggle = player::danmaku_toggle(
            self.control_icon(
                "danmaku-toggle",
                if enabled { "chat-lines" } else { "chat-lines-off" },
                self.danmaku_toggle_label(),
                Some(Shortcut::Danmaku),
                cx,
            )
            .on_click(cx.listener(|view, event, window, cx| {
                player::input::focus_after_pointer(event, &view.focus, window, cx);
                view.toggle_danmaku(cx);
            })),
            enabled,
            self.palette.player(),
            cx,
        );
        let toggle = if layout == ControlLayout::Compact {
            self.floating_danmaku_editor(toggle, width, window, cx)
                .into_any_element()
        } else {
            toggle.into_any_element()
        };
        let settings = boundary
            .filter(|_| self.control_menu.active() == Some(ControlPanel::DanmakuSettings))
            .map(|bounds| (bounds, self.render_danmaku_settings(fullscreen, window, cx)));
        let settings_focus = window
            .use_keyed_state(("danmaku-settings-trigger", cx.entity_id()), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let editor = match layout {
            ControlLayout::Wide => self
                .danmaku_editor(width, window, cx)
                .map(|editor| ToolbarEditor::Inline(editor.into_any_element())),
            ControlLayout::Medium => self.danmaku_compose_button("pencil", cx).map(|trigger| {
                let popup = self.floating_danmaku_editor(trigger, width, window, cx);
                ToolbarEditor::Trigger(popup.into_any_element())
            }),
            ControlLayout::Compact | ControlLayout::CompactQueue => None,
        };
        player::danmaku_toolbar(
            toggle,
            self.danmaku_settings_popover(
                self.control_icon("danmaku-settings", "sliders-horizontal", "弹幕设置", None, cx)
                    .track_focus(&settings_focus)
                    .capture_any_mouse_down(move |event, window, cx| {
                        if event.button == MouseButton::Left {
                            window.focus(&settings_focus, cx);
                        }
                    })
                    .when(!enabled && settings.is_none(), |button| button.opacity(INACTIVE_OPACITY)),
                settings,
                cx,
            ),
            editor,
        )
    }

    pub(crate) fn danmaku_list_button(&self, cx: &Context<Self>) -> Button {
        ui_kit::ui::button("danmaku-list", "弹幕列表", false).on_click(cx.listener(
            move |view, _, window, cx| {
                view.close_control_panel();
                view.show_danmaku_list(true, cx);
                view.show_controls(window, cx);
                cx.notify();
            },
        ))
    }

    pub(crate) fn show_danmaku_list(&mut self, popover: bool, cx: &mut Context<Self>) {
        if self.bind_danmaku(cx).is_none() {
            return;
        }
        if popover {
            self.control_menu.replace_content(ControlPanel::DanmakuList);
        } else {
            self.sidebar_tab = Some(SidebarTab::Danmaku);
        }
        if self.playback_kind().supports_online_danmaku() {
            self.danmaku.refresh_account(&self.api);
        }
        let page = self.danmaku_position().map_or(1, segment_index);
        self.open_danmaku_list(page, cx);
    }

    pub(crate) fn danmaku_list(&self, height: Option<f32>, cx: &Context<Self>) -> Option<Div> {
        self.danmaku
            .list
            .as_ref()
            .map(|list| self.render_danmaku_list(list, height, ListSurface::Popover, cx))
    }

    pub(crate) fn sidebar_danmaku_list(
        &self,
        height: Option<f32>,
        focused: bool,
        frame: &ScrollFrame<ElementId>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        self.danmaku.list.as_ref().map(|list| {
            self.render_danmaku_list(list, height, ListSurface::Sidebar { focused, frame }, cx)
        })
    }

    pub(crate) fn ensure_cached_danmaku_list(&mut self, cx: &mut Context<Self>) {
        if self.danmaku.list.is_none() {
            let page = self.danmaku.pages.first_key_value().map_or(1, |(&page, _)| page);
            self.open_danmaku_list(page, cx);
        }
    }

    pub(crate) fn prepare_sidebar_danmaku(&mut self, cx: &mut Context<Self>) {
        if self.danmaku.list.is_none() {
            self.show_danmaku_list(false, cx);
        }
        if let Some(list) = &self.danmaku.list {
            list.revealed.set(None);
        }
    }

    pub(crate) fn has_keyboard_danmaku(&self) -> bool {
        self.danmaku.list.as_ref().is_some_and(|list| {
            self.danmaku
                .pages
                .get(&list.page)
                .is_some_and(|page| list.keyboard_index(&page.rows).is_some())
        })
    }

    pub(crate) fn keyboard_danmaku_action(
        &mut self,
        command: SidebarCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self.danmaku_page_count();
        let writing = self.danmaku.write.is_some();
        let Some(list) = &mut self.danmaku.list else {
            return;
        };
        let Some(page) = self.danmaku.pages.get(&list.page) else {
            return;
        };
        let current = list.keyboard_index(&page.rows);
        if !writing && matches!(page.fetch, Fetch::Ready) {
            let next = match command {
                SidebarCommand::Previous if current.unwrap_or(0) == 0 && list.page > 1 => {
                    Some((list.page - 1, PageEdge::Last))
                }
                SidebarCommand::Next
                    if current == page.rows.len().checked_sub(1)
                        && last.is_some_and(|last| list.page < last) =>
                {
                    Some((list.page + 1, PageEdge::First))
                }
                _ => None,
            };
            if let Some((page, edge)) = next {
                self.show_danmaku_page(page, edge, cx);
                return;
            }
        }
        let Some(current) = current else {
            return;
        };
        let index = match command {
            SidebarCommand::Previous => current.saturating_sub(1),
            SidebarCommand::Next => (current + 1).min(page.rows.len() - 1),
            SidebarCommand::Open => current,
            _ => return,
        };
        let row = &page.rows[index];
        let position = row.position;
        if list.selected != Some(row.id) {
            list.selected = Some(row.id);
            list.report = None;
            self.danmaku.notice = None;
        }
        list.revealed.set(None);
        if command == SidebarCommand::Open {
            self.seek_to_time(position, window, cx);
        }
        self.episodes_anchor.scroll_to(window, cx);
        cx.notify();
    }

    pub(crate) fn danmaku_feedback(&self, cx: &Context<Self>) -> Option<Div> {
        let error = self.danmaku.notice.as_deref().or(self.danmaku.prefs_error.as_deref());
        let notice = error.or(self.danmaku.send_confirmation.as_ref().map(|_| "弹幕已发送。"))?;
        Some(
            div()
                .absolute()
                .bottom(px(player::VOD_STRIP) + FLOATING_HEIGHT + FLOATING_GAP * 2.)
                .left_2()
                .max_w_full()
                .flex()
                .items_center()
                .gap_1()
                .pl_2()
                .when(error.is_none(), |feedback| feedback.pr_2().py_1())
                .rounded_md()
                .bg(rgb(self.palette.player().popover))
                .text_sm()
                .text_color(rgb(self.palette.player().ink))
                .child(notice.to_owned())
                .when(error.is_some(), |feedback| {
                    feedback.child(
                        panel_button("dismiss-danmaku-feedback", "×")
                            .accessibility_label("关闭弹幕提示")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.danmaku.notice = None;
                                view.danmaku.prefs_error = None;
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    pub(super) fn danmaku_position(&self) -> Option<Duration> {
        let Playback::Active { status, progress: Progress::Following, .. } = &self.playback else {
            return None;
        };
        status.confirmed_position
    }

    fn danmaku_page_count(&self) -> Option<u64> {
        if let Some(Load::Ready(index)) = &self.danmaku.index {
            return Some(index.segments.max(1));
        }
        if let Playback::Active { status, .. } = &self.playback
            && let Ok(duration) = Duration::try_from_secs_f64(status.duration)
            && !duration.is_zero()
        {
            return Some(segment_index(duration.saturating_sub(Duration::from_millis(1))));
        }
        self.danmaku
            .pages
            .last_key_value()
            .map(|(&page, _)| page)
            .filter(|_| self.playback_kind().uses_cached_danmaku())
    }

    pub(super) fn open_danmaku_list(&mut self, page: u64, cx: &mut Context<Self>) {
        self.show_danmaku_page(page, PageEdge::First, cx);
    }

    fn show_danmaku_page(&mut self, page: u64, initial_row: PageEdge, cx: &mut Context<Self>) {
        let page = self.danmaku_page_count().map_or(page, |last| page.min(last));
        self.danmaku.list = Some(List {
            page,
            selected: None,
            report: None,
            initial_row,
            sidebar_scroll: UniformListScrollHandle::new(),
            revealed: Cell::new(None),
        });
        self.danmaku.notice = None;
        self.fetch_danmaku_index(false, cx);
        self.fetch_danmaku_segment(page, SegmentRequest::Load, cx);
        cx.notify();
    }

    fn render_danmaku_list(
        &self,
        list: &List,
        height: Option<f32>,
        surface: ListSurface<'_>,
        cx: &Context<Self>,
    ) -> Div {
        let cached = self.playback_kind().uses_cached_danmaku();
        let state = &self.danmaku;
        let data = state.pages.get(&list.page);
        let fetch = data.map(|data| &data.fetch);
        let (caption, refresh_disabled) = match fetch {
            Some(Fetch::Loading { .. }) => ("正在加载弹幕…".into(), true),
            Some(Fetch::Ready) if data.is_some_and(|page| page.closed) => {
                ("此分 P 已关闭弹幕。".into(), false)
            }
            Some(Fetch::Failed { .. }) => ("弹幕暂不可用".into(), false),
            Some(Fetch::Ready) => (format!("{} 条弹幕", data.map_or(0, |data| data.rows.len())), false),
            _ if cached => ("此页没有缓存弹幕".into(), false),
            _ => (String::new(), false),
        };
        let page = list.page;
        let total = self.danmaku_page_count();
        let rows = data.map(|data| data.rows.clone()).unwrap_or_default();
        let time_width = rows.last().map_or(px(38.), |row| {
            let length = timestamp(row.position.as_secs_f64()).len();
            px(38. + length.saturating_sub("00:00".len()) as f32 * 7.)
        });
        let selected = list.selected;
        let keyboard_row = match surface {
            ListSurface::Sidebar { focused, .. } => {
                let row = focused
                    .then(|| list.keyboard_index(&rows))
                    .flatten()
                    .map(|index| (rows[index].id, index));
                if list.revealed.replace(row) != row
                    && let Some((_, index)) = row
                {
                    list.sidebar_scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                }
                row.map(|(id, _)| id)
            }
            ListSurface::Popover => None,
        };
        let weak = cx.weak_entity();
        let video = state.video.clone();
        let palette = match surface {
            ListSurface::Popover => self.palette.player(),
            ListSurface::Sidebar { .. } => self.palette,
        };
        let rows_panel = (!rows.is_empty()).then(|| {
            let rows = rows.clone();
            let count = rows.len();
            let list_scroll = &list.sidebar_scroll;
            let hints = self.list_hints.clone();
            let list = uniform_list(("danmaku-rows", page), count, move |range, _, cx| {
                let quick = weak.upgrade().and_then(|view| view.read(cx).danmaku.quick.as_ref());
                rows[range]
                    .iter()
                    .map(|row| {
                        let id = row.id;
                        let position = row.position;
                        let weak = weak.clone();
                        let menu_view = weak.clone();
                        let menu_video = video.clone();
                        let content = row.display_text().to_owned();
                        let blocked = quick.is_some_and(|quick| quick.exact.contains(&content));
                        let block_view = weak.clone();
                        let block_video = video.clone();
                        let block_text = content.clone();
                        div()
                            .id(("danmaku-row", id.get()))
                            .w_full()
                            .h(px(SIDEBAR_ROW_HEIGHT))
                            .px_2()
                            .gap(SIDEBAR_COLUMN_GAP)
                            .group("danmaku-row")
                            .flex()
                            .items_center()
                            .text_sm()
                            .cursor_pointer()
                            .when(selected == Some(id), |row| row.bg(palette.subtle_fill()))
                            .hover(move |style| style.bg(palette.hover_fill()))
                            .when(keyboard_row == Some(id), |row| {
                                row.border_1()
                                    .border_color(rgb(palette.accent))
                                    .bg(rgb(palette.accent).opacity(0.12))
                                    .relative()
                                    .children(crate::guide::sidebar_open_cap(&hints, cx))
                            })
                            .child(
                                div()
                                    .w(time_width)
                                    .flex_none()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(palette.muted))
                                    .font_features(ui_kit::ui::tabular_numbers())
                                    .child(timestamp(row.position.as_secs_f64())),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children(row.picture.as_deref().map(|picture| {
                                                div()
                                                    .flex_none()
                                                    .size(px(18.))
                                                    .child(ui::emote::image(picture.url().as_str()))
                                            }))
                                            .child(div().min_w_0().truncate().child(content.clone())),
                                    )
                                    .when(!blocked && !content.trim().is_empty(), |text| {
                                        text.child(
                                            div()
                                                .absolute()
                                                .right_0()
                                                .top_0()
                                                .bottom_0()
                                                .flex()
                                                .items_center()
                                                .invisible()
                                                .group_hover("danmaku-row", |style| style.visible())
                                                .bg(palette.subtle_fill())
                                                .pl(SIDEBAR_COLUMN_GAP)
                                                .child(
                                                    panel_button(("danmaku-block", id.get()), "屏蔽")
                                                        .xsmall()
                                                        .tab_stop(false)
                                                        .accessibility_label(BlockContent::Exact.label())
                                                        .tooltip(BlockContent::Exact.label())
                                                        .on_click(move |_, _, cx| {
                                                            cx.stop_propagation();
                                                            let _ = block_view.update(cx, |view, cx| {
                                                                if view.danmaku.video == block_video {
                                                                    view.block_exact_danmaku(
                                                                        &block_text,
                                                                        cx,
                                                                    );
                                                                }
                                                            });
                                                        }),
                                                ),
                                        )
                                    }),
                            )
                            .when(blocked, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(palette.muted))
                                        .child("已屏蔽"),
                                )
                            })
                            .children(mode_badge(row.mode).map(|mode| {
                                div()
                                    .flex_none()
                                    .rounded(px(3.))
                                    .px(px(3.))
                                    .bg(rgb(palette.muted).opacity(0.08))
                                    .text_xs()
                                    .line_height(px(15.))
                                    .text_color(rgb(palette.muted))
                                    .child(mode)
                            }))
                            .focusable()
                            .tab_stop(true)
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    if cached {
                                        view.seek_to(position.as_secs_f64());
                                    } else if let Some(list) = &mut view.danmaku.list {
                                        list.selected = Some(id);
                                        list.report = None;
                                    }
                                    view.danmaku.notice = None;
                                    cx.notify();
                                });
                            })
                            .context_menu(move |menu, _, _| {
                                [BlockContent::Exact, BlockContent::Keyword].into_iter().fold(
                                    menu,
                                    |menu, action| {
                                        let view = menu_view.clone();
                                        let video = menu_video.clone();
                                        let content = content.clone();
                                        menu.item(PopupMenuItem::new(action.label()).on_click(
                                            move |_, window, cx| {
                                                let _ = view.update(cx, |view, cx| {
                                                    if view.danmaku.video == video {
                                                        match action {
                                                            BlockContent::Exact => {
                                                                view.block_exact_danmaku(&content, cx);
                                                            }
                                                            BlockContent::Keyword => {
                                                                view.block_danmaku_content(
                                                                    &content, action, window, cx,
                                                                );
                                                            }
                                                        }
                                                    }
                                                });
                                            },
                                        ))
                                    },
                                )
                            })
                    })
                    .collect::<Vec<_>>()
            })
            .h(px((SIDEBAR_ROW_HEIGHT * count as f32).min(height.unwrap_or(224.))))
            .w_full()
            .when(matches!(surface, ListSurface::Sidebar { .. }), |rows| {
                rows.track_scroll(list_scroll)
            });
            match surface {
                ListSurface::Sidebar { frame, .. } => {
                    let scroll = &list_scroll.0.borrow().base_handle;
                    frame.chain_vertical_scroll(SidebarTab::Danmaku.scroll_id(), scroll, list)
                }
                ListSurface::Popover => div()
                    .id("danmaku-list-scroll")
                    .w_full()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(list),
            }
        });
        let actions = div()
            .when_some(total.filter(|&last| last > 1), |actions, last| {
                actions
                    .child(
                        sidebar_tool_button("danmaku-prev", "chevron-left", "上一页")
                            .disabled(page <= 1 || state.write.is_some())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.open_danmaku_list(page.saturating_sub(1).max(1), cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(rgb(palette.muted))
                            .font_features(ui_kit::ui::tabular_numbers())
                            .child(format!("{page} / {last}")),
                    )
                    .child(
                        sidebar_tool_button("danmaku-next", "chevron-right", "下一页")
                            .disabled(page >= last || state.write.is_some())
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.open_danmaku_list(page + 1, cx)),
                            ),
                    )
            })
            .when(!cached, |actions| {
                actions.child(
                    sidebar_tool_button("danmaku-refresh", "refresh", "刷新列表")
                        .disabled(refresh_disabled || state.write.is_some())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.danmaku.refresh_account(&view.api);
                            view.danmaku.notice = None;
                            view.fetch_danmaku_index(true, cx);
                            view.fetch_danmaku_segment(page, SegmentRequest::Refresh, cx);
                        })),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(sidebar_toolbar(caption, actions, palette))
            .when(
                matches!(state.index, Some(Load::Failed(_)))
                    && !matches!(fetch, Some(Fetch::Failed { .. })),
                |panel| {
                    panel.child(div().text_xs().text_color(rgb(palette.muted)).child("弹幕分页暂不可用"))
                },
            )
            .children(rows_panel)
            .when(!cached, |panel| {
                panel.children(
                    list.selected
                        .and_then(|id| rows.iter().find(|row| row.id == id))
                        .map(|row| self.render_row_actions(row, list.report.as_ref(), cx)),
                )
            })
    }

    fn render_row_actions(&self, row: &Danmaku, report: Option<&Report>, cx: &Context<Self>) -> Div {
        let id = row.id;
        let text = row.display_text().to_owned();
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(panel_button("danmaku-copy", "复制").on_click(move |_, _, cx| {
                copy_danmaku(&text, cx);
            }))
            .child(self.danmaku_like_button("danmaku-like", id).on_click(
                cx.listener(move |view, _, window, cx| view.toggle_danmaku_like(id, window, cx)),
            ))
            .when(row.likes > 0, |actions| {
                actions.child(div().text_sm().child(format!("{} 赞", row.likes)))
            })
            .child(
                panel_button("danmaku-report", "举报")
                    .disabled(self.danmaku.write.is_some())
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.danmaku_writer(cx).is_some()
                            && let Some(list) = &mut view.danmaku.list
                        {
                            list.report = Some(Report {
                                reason: None,
                                detail: cx
                                    .new(|cx| InputState::new(window, cx).placeholder("补充举报原因")),
                            });
                        }
                        cx.notify();
                    })),
            );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(actions)
            .children(report.map(|report| self.render_report(id, report.reason, &report.detail, cx)))
    }

    fn render_report(
        &self,
        id: Id,
        reason: Option<i32>,
        detail: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> Div {
        let input = detail.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child("选择举报原因"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(REPORT_REASONS.map(|(code, label)| {
                        panel_button(("danmaku-reason", code as usize), label)
                            .selected(reason == Some(code))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(List { report: Some(Report { reason, .. }), .. }) =
                                    &mut view.danmaku.list
                                {
                                    *reason = Some(code);
                                }
                                cx.notify();
                            }))
                    })),
            )
            .when(reason == Some(11), |report| {
                report.child(Input::new(detail).accessibility_id("danmaku-report-detail"))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        panel_button("confirm-danmaku-report", "提交举报")
                            .disabled(reason.is_none() || self.danmaku.write.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(reason) = reason {
                                    let detail = input.read(cx).value().trim().to_owned();
                                    if reason == 11 && detail.is_empty() {
                                        view.danmaku.notice = Some("请补充举报原因。".into());
                                        cx.notify();
                                    } else {
                                        view.danmaku_row_action(
                                            id,
                                            Action::Report { reason, detail },
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            })),
                    )
                    .child(panel_button("danmaku-action-cancel", "取消").on_click(cx.listener(
                        |view, _, _, cx| {
                            if let Some(list) = &mut view.danmaku.list {
                                list.report = None;
                            }
                            cx.notify();
                        },
                    ))),
            )
    }

    pub(super) fn danmaku_hover_actions(&self, id: Id, view: WeakEntity<Self>, cx: &App) -> Div {
        let copy_view = view.clone();
        let like_view = view.clone();
        let recall_view = view.clone();
        let own = self.danmaku_row(id).and_then(|row| self.own_danmaku_uid(row)).is_some();
        let liked = self.danmaku_liked(id);
        let ink = rgb(0xf4f5f7);
        let edge = white().opacity(0.12);
        let danger = rgb(0xffaaaa);
        let primary = ButtonCustomVariant::new(cx)
            .foreground(ink.into())
            .hover(ink.opacity(0.10).into())
            .active(ink.opacity(0.16).into());
        let secondary = ButtonCustomVariant::new(cx)
            .foreground(ink.opacity(0.70).into())
            .hover_foreground(danger.into())
            .hover(danger.opacity(0.10).into())
            .active(danger.opacity(0.16).into());
        let hover_button = |element, label: &'static str, icon, variant| {
            Button::new((element, id.get()))
                .xsmall()
                .custom(variant)
                .h(HOVER_BUTTON_HEIGHT)
                .px(px(6.))
                .rounded(px(4.))
                .accessibility_label(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .child(Icon::empty().path(format!("iconoir/{icon}.svg")).with_size(px(13.)))
                        .child(label),
                )
        };
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(3.))
            .h(HOVER_HEIGHT)
            .rounded(px(7.))
            .bg(rgb(0x16181d).opacity(0.90))
            .border_1()
            .border_color(edge)
            .shadow(vec![BoxShadow {
                color: black().opacity(0.36),
                offset: point(px(0.), px(2.)),
                blur_radius: px(9.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                hover_button(
                    "danmaku-hover-like",
                    if liked { "取消点赞" } else { "点赞" },
                    "thumbs-up",
                    primary,
                )
                .toggled(liked)
                .disabled(self.danmaku.write.is_some())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = like_view.update(cx, |view, cx| {
                        if view.hovered_danmaku(id, cx).is_some() {
                            view.toggle_danmaku_like(id, window, cx);
                        }
                    });
                }),
            )
            .child(hover_button("danmaku-hover-copy", "复制", "copy", primary).on_click(
                move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = copy_view.update(cx, |view, cx| {
                        if let Some(row) = view.hovered_danmaku(id, cx) {
                            copy_danmaku(row.display_text(), cx);
                        }
                    });
                },
            ))
            .child(div().mx(px(2.)).w(px(1.)).h(px(14.)).flex_none().bg(edge))
            .when(own, |menu| {
                menu.child(
                    hover_button("danmaku-hover-recall", "删除", "trash", secondary)
                        .disabled(self.danmaku.write.is_some())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = recall_view.update(cx, |view, cx| {
                                view.confirm_danmaku_recall(id, window, cx);
                            });
                        }),
                )
            })
            .children(
                [
                    (BlockContent::Exact, "本P同文", "danmaku-hover-block-exact"),
                    (BlockContent::Keyword, "全局相似", "danmaku-hover-block-keyword"),
                ]
                .map(|(action, label, element)| {
                    let view = view.clone();
                    hover_button(element, label, "ban", secondary)
                        .accessibility_label(action.label())
                        .tooltip(action.label())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = view.update(cx, |view, cx| {
                                if let Some(row) = view.hovered_danmaku(id, cx) {
                                    let content = row.display_text().to_owned();
                                    view.block_danmaku_content(&content, action, window, cx);
                                }
                            });
                        })
                }),
            )
    }

    fn block_exact_danmaku(&mut self, content: &str, cx: &mut Context<Self>) -> Option<bool> {
        if content.trim().is_empty() {
            self.danmaku.notice = Some("空白弹幕无法屏蔽。".into());
            cx.notify();
            return None;
        }
        let inserted = self.danmaku_quick_mut(cx)?.exact.insert(content.to_owned());
        if inserted {
            self.danmaku.rebuild_cues();
            cx.notify();
        }
        Some(inserted)
    }

    fn block_danmaku_content(
        &mut self,
        content: &str,
        action: BlockContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keyword = content.trim();
        if keyword.is_empty() {
            self.danmaku.notice = Some("空白弹幕无法屏蔽。".into());
            cx.notify();
            return;
        }
        match action {
            BlockContent::Exact => {
                let Some(inserted) = self.block_exact_danmaku(content, cx) else {
                    return;
                };
                let message = if inserted {
                    "当前分 P 已屏蔽相同内容。"
                } else {
                    "当前分 P 已屏蔽过这段内容。"
                };
                window.push_notification(message, cx);
            }
            BlockContent::Keyword if self.danmaku.prefs.has_keyword(keyword) => {
                window.push_notification("该内容已在全局弹幕屏蔽词中。", cx);
            }
            BlockContent::Keyword => {
                self.danmaku.notice = None;
                cx.emit(DanmakuPreferences::AddKeyword(keyword.to_owned()));
            }
        }
        cx.notify();
    }

    pub(super) fn hovered_danmaku(&self, id: Id, cx: &App) -> Option<&Danmaku> {
        if !matches!(&self.playback, Playback::Active { status, progress, .. }
            if status.phase != Phase::Ended && !matches!(progress, Progress::Seeking { .. }))
            || !self.danmaku.prefs.enabled
            || !self.danmaku.prefs.hover_actions
            || !self.danmaku.overlay.read(cx).is_hovering(id)
        {
            return None;
        }
        self.danmaku_row(id)
    }

    fn danmaku_row(&self, id: Id) -> Option<&Danmaku> {
        self.danmaku
            .pages
            .values()
            .find_map(|page| page.rows.iter().find(|row| row.id == id))
    }

    fn own_danmaku_uid(&self, row: &Danmaku) -> Option<Id> {
        self.danmaku
            .uid()
            .filter(|&uid| row.user_hash == Some(UserHash::from_uid(uid)))
    }

    fn confirm_danmaku_recall(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.danmaku.write.is_some() {
            return;
        }
        let Some(row) = self.hovered_danmaku(id, cx) else {
            return;
        };
        let Some(owner) = self.own_danmaku_uid(row) else {
            return;
        };
        let response = ui::confirm(
            window,
            cx,
            "删除这条弹幕？",
            Some(row.display_text().to_owned().into()),
            ConfirmAction::Danger("删除"),
        );
        self.danmaku.write = Some(cx.spawn_in(window, async move |view, cx| {
            let confirmed = response.recv().await == Ok(true);
            let _ = view.update_in(cx, |view, window, cx| {
                view.danmaku.write = None;
                if confirmed && view.danmaku.uid() == Some(owner) {
                    view.danmaku_row_action(id, Action::Recall, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn danmaku_like_button(&self, element: impl Into<gpui_kit::ElementId>, id: Id) -> Button {
        let liked = self.danmaku_liked(id);
        panel_button(element, if liked { "取消点赞" } else { "点赞" })
            .selected(liked)
            .disabled(self.danmaku.write.is_some())
    }

    fn danmaku_liked(&self, id: Id) -> bool {
        self.danmaku
            .uid()
            .is_some_and(|uid| self.danmaku.liked.contains(&(uid, id)))
    }

    fn toggle_danmaku_like(&mut self, id: Id, window: &Window, cx: &mut Context<Self>) {
        self.danmaku_row_action(id, Action::Like(!self.danmaku_liked(id)), window, cx);
    }

    fn danmaku_row_action(&mut self, id: Id, action: Action, window: &Window, cx: &mut Context<Self>) {
        let Some(account) = self.danmaku_writer(cx) else {
            return;
        };
        let Some(session) = account.session else {
            return;
        };
        let Some(video) = self.danmaku.video.clone() else {
            return;
        };
        let uid = session.account().mid;
        let api = self.api.clone();
        let liked = match action {
            Action::Like(liked) => Some(liked),
            _ => None,
        };
        let recall = matches!(action, Action::Recall);
        self.danmaku.notice = None;
        self.danmaku.write = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    api.danmaku().danmaku_action(
                        &video.bvid,
                        video.cid,
                        id,
                        action,
                        &session,
                        account.buvid.as_ref(),
                    )
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                let state = &mut view.danmaku;
                state.write.take();
                let success = result.is_ok();
                match result {
                    Ok(_) if recall => {
                        state.sent.remove(&id);
                        state.recalled.insert(id);
                        for page in state
                            .pages
                            .values_mut()
                            .filter(|page| page.rows.iter().any(|row| row.id == id))
                        {
                            Arc::make_mut(&mut page.rows).retain(|row| row.id != id);
                        }
                        state.rebuild_cues();
                        if let Some(list) = &mut state.list
                            && list.selected == Some(id)
                        {
                            list.selected = None;
                        }
                    }
                    Ok(outcome) if let Some(liked) = liked => {
                        if liked {
                            state.liked.insert((uid, id));
                        } else {
                            state.liked.remove(&(uid, id));
                        }
                        if outcome == ActionResult::Applied {
                            for page in state.pages.values_mut() {
                                if let Some(index) = page.rows.iter().position(|row| row.id == id) {
                                    let row = &mut Arc::make_mut(&mut page.rows)[index];
                                    row.likes = if liked {
                                        row.likes.saturating_add(1)
                                    } else {
                                        row.likes.saturating_sub(1)
                                    };
                                }
                            }
                        }
                    }
                    Ok(_) => window.push_notification("举报已提交。", cx),
                    Err(error) => state.notice = Some(format!("操作失败。{error}")),
                }
                if success && let Some(list) = &mut state.list {
                    list.report = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn copy_danmaku(text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
}

fn mode_badge(mode: Mode) -> Option<&'static str> {
    match mode {
        Mode::Scroll => None,
        Mode::Top => Some("顶"),
        Mode::Bottom => Some("底"),
        Mode::Reverse => Some("逆"),
        Mode::Advanced => Some("高"),
        Mode::Other(_) => Some("其"),
    }
}
