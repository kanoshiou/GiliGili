use gpui_kit::{
    AnyElement, BoxShadow, Context, MouseButton, MouseUpEvent, Pixels, Window,
    assets::IconName,
    black,
    component::{Selectable, button::Button},
    div, point,
    prelude::*,
    px, rgb, rgba,
};

use ui_core::snapshot::Load;
use ui_core::services::CurrentSettings;
use ui_comments::CommentsPresentation;
use ui_core::preferences::media::{MediaChange, PlayerSidebarWidth};
use ui_core::shortcuts::Shortcut;
use ui_kit::ui::{
    self,
    split::{HandleEdge, horizontal_split_handle, resize_rail_available},
    theme::PlayerTheme,
};

use super::{
    CommentsAccess, DetailView,
    overlay::{FULLSCREEN_SURFACE, SidebarLayout},
};

const INSET: f32 = 10.;
const SEPARATOR: f32 = 1.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SidebarTab {
    #[default]
    Comments,
    Related,
    Episodes,
}

impl SidebarTab {
    fn id(self) -> &'static str {
        match self {
            Self::Comments => "player-sidebar-comments",
            Self::Related => "player-sidebar-related",
            Self::Episodes => "player-sidebar-episodes",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Sidebar {
    open: bool,
    tab: SidebarTab,
    preview_width: Option<PlayerSidebarWidth>,
}

impl Sidebar {
    pub(super) fn show_episodes(&mut self) {
        self.tab = SidebarTab::Episodes;
        self.open = true;
    }

    pub(super) fn close(&mut self) -> bool {
        self.preview_width = None;
        std::mem::take(&mut self.open)
    }

    pub(super) fn continuation(self) -> Self {
        Self { preview_width: None, ..self }
    }
}

impl DetailView {
    pub(super) fn player_sidebar_width(&self, cx: &Context<Self>) -> PlayerSidebarWidth {
        self.player_sidebar
            .preview_width
            .unwrap_or_else(|| cx.global::<CurrentSettings>().0.media.player_sidebar_width)
    }

    fn preview_player_sidebar_width(
        &mut self,
        width: &Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = cx.global::<CurrentSettings>().0.media.player_sidebar_width;
        let viewport = self.player_sidebar_viewport_width(window);
        if let Some(width) = width {
            let width = PlayerSidebarWidth::dragged(f32::from(*width), viewport);
            let preview = (f32::from(u16::from(width)) != saved.fits(viewport).floor()).then_some(width);
            if std::mem::replace(&mut self.player_sidebar.preview_width, preview) != preview {
                cx.notify();
            }
        } else {
            let default = PlayerSidebarWidth::default();
            if default != saved {
                cx.emit(MediaChange::PlayerSidebarWidth(default));
            }
        }
    }

    fn commit_player_sidebar_width(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left
            && let Some(width) = self.player_sidebar.preview_width.take()
        {
            cx.emit(MediaChange::PlayerSidebarWidth(width));
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn player_sidebar_open(&self) -> bool {
        self.player_sidebar.open
    }

    pub(super) fn player_sidebar_shows_comments(&self) -> bool {
        self.player_sidebar.tab == SidebarTab::Comments
    }

    pub(super) fn player_sidebar_comments_visible(&self) -> bool {
        self.player_sidebar_open() && self.player_sidebar_shows_comments()
    }

    pub(super) fn player_sidebar_related_visible(&self) -> bool {
        self.player_sidebar_open() && self.player_sidebar.tab == SidebarTab::Related
    }

    fn player_sidebar_tabs(&self) -> [(SidebarTab, bool); 3] {
        let comments = self.video_comment_target().is_some()
            || matches!(self.detail, Load::Loading) && self.comments_enabled();
        [
            (SidebarTab::Comments, comments),
            (SidebarTab::Related, self.playback_kind().supports_related_videos()),
            (SidebarTab::Episodes, self.player_sidebar_episode_tab().is_some()),
        ]
    }

    pub(super) fn player_sidebar_available(&self) -> bool {
        !self.media.audio_only && self.player_sidebar_tabs().into_iter().any(|(_, available)| available)
    }

    pub(super) fn player_sidebar_toggle_available(&self, window: &Window) -> bool {
        self.expanded_player_mode(window).is_some()
            && !window.is_fullscreen_transitioning()
            && !self.controls_locked(window)
            && self.player_sidebar_available()
    }

    pub(super) fn player_sidebar_button(&self, window: &Window, cx: &Context<Self>) -> Option<Button> {
        if !self.player_sidebar_toggle_available(window) {
            return None;
        }
        let open = self.player_sidebar_open();
        Some(
            self.control_icon(
                "player-sidebar-toggle",
                "panel-right",
                if open { "收起侧栏" } else { "显示侧栏" },
                Some(Shortcut::PlayerSidebar),
                cx,
            )
            .selected(open)
            .aria_expanded(open)
            .on_click(cx.listener(|view, _, window, cx| view.toggle_player_sidebar(window, cx))),
        )
    }

    pub(super) fn toggle_player_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.player_sidebar_toggle_available(window) && !self.close_player_sidebar(window, cx) {
            self.open_player_sidebar(window, cx);
        }
    }

    pub(super) fn player_episodes_visible(&self) -> bool {
        self.player_sidebar.open && self.player_sidebar.tab == SidebarTab::Episodes
    }

    pub(super) fn open_player_episodes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_playing_episode(None);
        self.player_sidebar.show_episodes();
        self.open_player_sidebar(window, cx);
    }

    fn open_player_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_player_input(cx);
        self.close_control_panel();
        if self.tools.panel_open() {
            self.dismiss_video_panel(window, cx);
        }
        if self.is_theater(window) {
            self.scroll.set_offset(Default::default());
        }
        self.player_sidebar.open = true;
        self.sync_player_sidebar(true, window, cx);
        self.focus_player_sidebar(window, cx);
        self.show_controls(window, cx);
        cx.notify();
    }

    pub(super) fn focus_player_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.player_sidebar_comments_visible()
            && let Some(comments) = self.video_comments(CommentsAccess::Requested, window, cx)
        {
            let focus = comments.read(cx).keyboard_focus().clone();
            window.focus(&focus, cx);
        } else {
            window.focus(&self.player_sidebar_focus, cx);
        }
    }

    pub(super) fn close_player_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.player_sidebar.close() {
            return false;
        }
        window.focus(&self.focus, cx);
        self.show_controls(window, cx);
        cx.notify();
        true
    }

    pub(super) fn sync_player_sidebar(
        &mut self,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !expanded || self.controls_locked(window) || !self.player_sidebar_available() {
            if self.player_sidebar.close() {
                window.focus(&self.focus, cx);
            }
            return;
        }
        if !window.is_window_active() {
            self.player_sidebar.preview_width = None;
        }
        if !self.player_sidebar_open() || matches!(self.detail, Load::Loading) {
            return;
        }
        let tabs = self.player_sidebar_tabs();
        if !tabs
            .into_iter()
            .any(|(tab, available)| available && tab == self.player_sidebar.tab)
            && let Some((tab, _)) = tabs.into_iter().find(|(_, available)| *available)
        {
            self.player_sidebar.tab = tab;
            window.focus(&self.player_sidebar_focus, cx);
        }
    }

    pub(super) fn player_sidebar_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let content = match self.player_sidebar.tab {
            SidebarTab::Related => Some(self.player_sidebar_related(window, cx).into_any_element()),
            SidebarTab::Episodes => self.player_sidebar_episode_tab().and_then(|(tab, _)| {
                self.player_episode_list(tab, super::episodes::EpisodeListLayout::PlayerSidebar, cx)
            }),
            SidebarTab::Comments => None,
        };
        div().size_full().min_h_0().flex().flex_col().child(
            content.unwrap_or_else(|| {
                ui::notice(self.palette.player(), "加载中…", None).into_any_element()
            }),
        )
    }

    pub(super) fn render_player_sidebar(
        &mut self,
        layout: SidebarLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.player_sidebar.tab;
        let palette = self.palette.player();
        let resizable = self.player_sidebar_open()
            && PlayerSidebarWidth::can_resize(self.player_sidebar_viewport_width(window))
            && resize_rail_available(window, cx);
        let resize = resizable.then(|| {
            horizontal_split_handle(
                "player-sidebar-width",
                px(layout.width),
                HandleEdge::Leading,
                palette,
                window,
                cx,
                Self::preview_player_sidebar_width,
            )
        });
        let content_width = (layout.width - 2. * INSET - SEPARATOR).max(1.);
        let comments = if self.player_sidebar_shows_comments() {
            self.video_comments(CommentsAccess::Requested, window, cx)
        } else {
            None
        };
        if let Some(comments) = &comments {
            comments.update(cx, |comments, cx| {
                comments.set_presentation(CommentsPresentation::PlayerSidebar, cx);
                comments.set_layout(content_width, palette, &self.comment_prefs, self.interactions, cx);
            });
        }
        let count = self.video_comment_target().and_then(|(subject, _)| {
            let comments = self.comments.as_ref()?.read(cx);
            comments.total_count().filter(|_| comments.subject() == Some(subject))
        });
        let episode_tab = self.player_sidebar_episode_tab();
        let tabs = ui::player::sidebar_tabs(palette)
            .flex_nowrap()
            .child(
                div()
                    .id("player-sidebar-tabs")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(self.player_sidebar_tabs().into_iter().filter_map(|(tab, available)| {
                        if !available && tab != selected {
                            return None;
                        }
                        let label = match tab {
                            SidebarTab::Comments => count.map_or_else(
                                || "评论".into(),
                                |count| format!("评论 {}", ui::grouped_count(count)),
                            ),
                            SidebarTab::Related => "相关推荐".into(),
                            SidebarTab::Episodes => {
                                episode_tab.map_or("选集", |(_, label)| label).into()
                            }
                        };
                        Some(
                            ui::chip(tab.id(), label, tab == selected, palette)
                                .flex_none()
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.player_sidebar.tab = tab;
                                    cx.notify();
                                })),
                        )
                    })),
            )
            .child(
                ui::page::icon_button("player-sidebar-close", IconName::X, "收起侧栏")
                    .flex_none()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.close_player_sidebar(window, cx);
                    })),
            );
        let body = match selected {
            SidebarTab::Comments => comments
                .map(|comments| {
                    comments
                        .cached(gpui_kit::StyleRefinement::default().min_h_0().flex_1().w_full())
                        .into_any_element()
                })
                .unwrap_or_else(|| ui::notice(palette, "加载中…", None).into_any_element()),
            SidebarTab::Related | SidebarTab::Episodes => div()
                .flex_1()
                .min_h_0()
                .child(self.player_sidebar_panel.element())
                .into_any_element(),
        };
        PlayerTheme::sidebar_scope(
            div()
                .id("player-sidebar")
                .track_focus(&self.player_sidebar_focus)
                .absolute()
                .top_0()
                .bottom(px(layout.bottom_inset()))
                .right(layout.right())
                .w(px(layout.width))
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(INSET))
                .pl(px(INSET + SEPARATOR))
                .bg(rgba(FULLSCREEN_SURFACE))
                .shadow(vec![BoxShadow {
                    color: black().opacity(0.25),
                    offset: point(px(-3.), px(0.)),
                    blur_radius: px(8.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .text_color(rgb(palette.ink))
                .overflow_hidden()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .capture_any_mouse_up(cx.listener(Self::commit_player_sidebar_width))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::commit_player_sidebar_width))
                .child(tabs)
                .child(body)
                .children(resize)
                .when(!resizable, |sidebar| {
                    sidebar.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(SEPARATOR))
                            .bg(palette.panel_border()),
                    )
                }),
            cx,
        )
    }
}
