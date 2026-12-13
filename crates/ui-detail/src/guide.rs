use gpui_kit::{App, Context, Div, Window, div, prelude::*, px, rgb};

use ui_core::shortcuts::{
    CommentCommand, FixedAction, MovePlayerPane, SeekInPlayerList, SidebarCommand, SidebarSection,
};
use ui_kit::ui::keycaps::{FixedHints, ShortcutHints, hint_cap};

use super::DetailView;

pub(super) fn sidebar_open_cap(hints: &FixedHints, cx: &App) -> Option<Div> {
    hints
        .cap(FixedAction::Sidebar(SidebarCommand::Open), cx)
        .map(|cap| cap.absolute().right_1().top_1())
}

impl DetailView {
    pub fn list_shortcut_available(&self, action: FixedAction, window: &Window, cx: &App) -> bool {
        match action {
            FixedAction::Pane(direction) => self.can_move_keyboard_pane(direction, window, cx),
            FixedAction::PaneSeek(_) => {
                self.can_seek_from_list(window, cx)
                    && ui_core::shortcuts::has_context(window, "PlayerLists")
            }
            FixedAction::Region(_) => self.can_cycle_keyboard_pane(window, cx),
            FixedAction::Sidebar(command) => self.sidebar_command_available(command, window, cx),
            FixedAction::Comment(command) => self
                .comments
                .as_ref()
                .is_some_and(|view| view.read(cx).command_available(command, window)),
            _ => false,
        }
    }

    pub fn set_shortcut_hints(
        &mut self,
        hints: ShortcutHints,
        list: FixedHints,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_hints.is_empty()
            && hints.is_empty()
            && self.list_hints.is_empty()
            && list.is_empty()
        {
            return;
        }
        if let Some(comments) = &self.comments {
            comments.update(cx, |comments, cx| comments.set_shortcut_hints(list.clone(), cx));
        }
        self.shortcut_hints = hints;
        self.list_hints = list;
        cx.notify();
    }

    pub(super) fn sidebar_heading_hint(&self, cx: &App) -> Option<Div> {
        self.list_hints
            .cap(FixedAction::Pane(MovePlayerPane::Right), cx)
            .or_else(|| {
                self.list_hints
                    .cap(FixedAction::Sidebar(SidebarCommand::JumpTo(SidebarSection::Playlist)), cx)
            })
            .map(|cap| cap.absolute().right_1().top_1())
    }

    pub(super) fn list_guide(&self, sidebar: Option<f32>, window: &Window, cx: &App) -> Option<Div> {
        use CommentCommand as C;
        use FixedAction::{Comment, Pane, PaneSeek, Region, Sidebar};
        use MovePlayerPane as P;
        use SidebarCommand as S;
        if self.list_hints.is_empty() {
            return None;
        }
        let hints = &self.list_hints;
        let pair =
            |label: &'static str, action: FixedAction, next: Option<FixedAction>| {
                let first = hints.keys(action);
                let second = next.map_or(&[][..], |next| hints.keys(next));
                let count = first.len().max(second.len());
                (count > 0).then(|| {
                    div().flex().flex_none().items_center().gap_1().child(label).children(
                        (0..count).map(|index| {
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(index > 0, |row| {
                                    row.child(div().text_color(rgb(self.palette.muted)).child("或"))
                                })
                                .children(
                                    [first.get(index), second.get(index)]
                                        .into_iter()
                                        .flatten()
                                        .map(|key| hint_cap(key.clone(), 1., cx)),
                                )
                        }),
                    )
                })
            };
        let single = |label, action| pair(label, action, None);
        let groups = [
            single("评论区", Pane(P::Down)),
            single("右侧栏", Pane(P::Right)),
            single("相关推荐", Pane(P::Recommendations)),
            pair("选择评论", Comment(C::Previous), Some(Comment(C::Next))),
            single("楼中楼", Comment(C::ToggleReplies)),
            pair("选择条目", Sidebar(S::Previous), Some(Sidebar(S::Next))),
            pair("切换标签", Sidebar(S::PreviousTab), Some(Sidebar(S::NextTab))),
            hints
                .keys(Sidebar(S::Open))
                .first()
                .and_then(|_| single(self.sidebar_open_label(cx), Sidebar(S::Open))),
            single("加入播放列表", Sidebar(S::Enqueue)),
            single("播放列表", Sidebar(S::JumpTo(SidebarSection::Playlist))),
            single("相关推荐", Sidebar(S::JumpTo(SidebarSection::Recommendations))),
            pair(
                "快退 / 快进",
                PaneSeek(SeekInPlayerList::Backward),
                Some(PaneSeek(SeekInPlayerList::Forward)),
            ),
            single("回到播放器", Pane(P::Up)),
            single("回到播放器", Pane(P::Left)),
            if hints.keys(Region(false)).is_empty() {
                single("上一区域", Region(true))
            } else if hints.keys(Region(true)).is_empty() {
                single("下一区域", Region(false))
            } else {
                pair("切换区域", Region(true), Some(Region(false)))
            },
        ];
        if groups.iter().all(Option::is_none) {
            return None;
        }
        let comments = self
            .comments
            .as_ref()
            .is_some_and(|view| view.read(cx).keyboard_focus().is_focused(window));
        Some(
            div()
                .absolute()
                .map(|bar| {
                    if comments {
                        bar.top_3()
                    } else if self.expanded_player_mode(window).is_some() {
                        bar.bottom(px(super::overlay::DOCK_FOOTPRINT + 8.))
                    } else {
                        bar.bottom_3()
                    }
                })
                .left_3()
                .right_3()
                .when_some(
                    sidebar.filter(|_| comments || self.expanded_player_mode(window).is_some()),
                    |bar, width| bar.mr(px(width)),
                )
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .max_w_full()
                        .justify_center()
                        .items_center()
                        .gap_x_3()
                        .gap_y_2()
                        .py_2()
                        .px_3()
                        .rounded_md()
                        .border_1()
                        .border_color(self.palette.panel_border())
                        .bg(rgb(self.palette.background))
                        .shadow_sm()
                        .text_color(rgb(self.palette.ink))
                        .text_xs()
                        .children(groups.into_iter().flatten()),
                ),
        )
    }
}
