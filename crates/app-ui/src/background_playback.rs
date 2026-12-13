mod resize;

use gpui_kit::{
    App, Context,
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button as ActionButton, ButtonVariants},
    },
    Div, FocusHandle, Stateful, Window,
    base::Button,
    div,
    prelude::*,
    px, rgb, rgba,
};

use crate::{
    Dismiss, MainView,
    navigation::Route,
    ui::{Palette, page, player, theme::player as color},
};

use resize::{INSET, Resize, Size};
use ui_core::playback::Presentation;
use ui_kit::ui::player::{BackgroundAudio, MiniPlayerContent, MiniPlayerToggle};

enum BackgroundSurface {
    External { audio: Option<BackgroundAudio> },
    Embedded { focus: FocusHandle, resize: Resize },
}

pub(crate) struct BackgroundPlayback {
    pub(crate) visit_id: u64,
    pub(crate) route: Route,
    surface: BackgroundSurface,
}

impl BackgroundPlayback {
    pub(crate) fn new(
        visit_id: u64,
        route: Route,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<MainView>,
    ) -> Self {
        let surface = match presentation {
            Presentation::External => {
                BackgroundSurface::External { audio: Self::read_audio(&route, cx) }
            }
            Presentation::Embedded => BackgroundSurface::Embedded {
                focus: cx.focus_handle(),
                resize: Resize::new(window, cx),
            },
        };
        Self { visit_id, route, surface }
    }

    pub(crate) fn is_external(&self) -> bool {
        matches!(self.surface, BackgroundSurface::External { .. })
    }

    fn read_audio(route: &Route, cx: &App) -> Option<BackgroundAudio> {
        match route {
            Route::Live { view, .. } => view.read(cx).background_audio(),
            Route::Detail { view, .. } => view.read(cx).background_audio(),
            _ => None,
        }
    }

    pub(crate) fn sync_audio(&mut self, cx: &App) -> bool {
        let BackgroundSurface::External { audio } = &mut self.surface else {
            return false;
        };
        let current = Self::read_audio(&self.route, cx);
        if current == *audio {
            return false;
        }
        *audio = current;
        true
    }

    fn embedded_focus(&self) -> Option<&FocusHandle> {
        match &self.surface {
            BackgroundSurface::Embedded { focus, .. } => Some(focus),
            BackgroundSurface::External { .. } => None,
        }
    }
}

impl MainView {
    pub(crate) fn embedded_player(&self) -> Option<&BackgroundPlayback> {
        self.background_playback
            .as_ref()
            .filter(|playback| playback.embedded_focus().is_some())
    }

    pub(crate) fn close_embedded_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focus) = self.embedded_player().and_then(BackgroundPlayback::embedded_focus) else {
            return;
        };
        let was_focused = focus.contains_focused(window, cx);
        self.stop_background_playback(Some(window), cx);
        if was_focused {
            self.restore_page_focus(window, cx);
        }
        cx.notify();
    }

    fn restore_background_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((visit_id, route)) = self
            .background_playback
            .as_ref()
            .map(|playback| (playback.visit_id, playback.route.clone()))
        else {
            return;
        };
        self.leave_current(window, cx);
        if let Route::Detail { view, .. } = &route {
            self.archive_detail(visit_id, view, window, cx);
        }
        self.history.push(route);
        self.show_current(window, cx);
    }

    fn toggle_background_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(playback) = self.background_playback.as_ref() else {
            return;
        };
        match &playback.route {
            Route::Detail { view, .. } => {
                view.update(cx, |view, cx| view.toggle_mini_player(window, cx))
            }
            Route::Live { view, .. } => view.update(cx, |view, cx| view.toggle_mini_player(cx)),
            _ => unreachable!(),
        }
    }

    pub(crate) fn audio_bar(&self, palette: Palette, cx: &Context<Self>) -> Option<Div> {
        let playback = self.background_playback.as_ref()?;
        let BackgroundSurface::External { audio: Some(audio) } = &playback.surface else {
            return None;
        };
        let back = match playback.route {
            Route::Live { .. } => "返回直播间",
            _ => "返回播放页",
        };
        let (icon, label) = match audio.toggle {
            Some(MiniPlayerToggle::Pause) => (IconName::Pause, "暂停音频"),
            Some(MiniPlayerToggle::Resume) => (IconName::Play, "继续播放音频"),
            None => (IconName::Play, audio.status),
        };
        Some(
            div()
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(palette.chrome_divider())
                .bg(palette.chrome_fill())
                .text_color(rgb(palette.ink))
                .child(
                    page::icon_button("background-audio-toggle", icon, label)
                        .custom(page::soft_accent_colors(palette, cx))
                        .size(px(30.))
                        .disabled(audio.toggle.is_none())
                        .on_click(
                            cx.listener(|view, _, window, cx| view.toggle_background_player(window, cx)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(palette.muted))
                        .child(audio.status),
                )
                .child(div().h(px(12.)).w(px(1.)).flex_none().bg(palette.panel_border()))
                .child(
                    Button::new("background-audio-title")
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .accessibility_label(format!("{back}，{}", audio.title))
                        .child(div().w_full().truncate().text_sm().child(audio.title.clone()))
                        .hover(move |title| title.text_color(rgb(palette.accent)))
                        .focus_visible(move |title| title.text_color(rgb(palette.accent)))
                        .on_click(
                            cx.listener(|view, _, window, cx| {
                                view.restore_background_player(window, cx)
                            }),
                        ),
                )
                .child(
                    ActionButton::new("background-audio-restore")
                        .small()
                        .ghost()
                        .flex_none()
                        .label(back)
                        .on_click(
                            cx.listener(|view, _, window, cx| {
                                view.restore_background_player(window, cx)
                            }),
                        ),
                )
                .child(
                    page::icon_button("background-audio-stop", IconName::X, "停止播放并关闭").on_click(
                        cx.listener(|view, _, window, cx| {
                            view.stop_background_playback(Some(window), cx);
                            view.restore_page_focus(window, cx);
                            cx.notify();
                        }),
                    ),
                ),
        )
    }

    pub(crate) fn mini_player(
        &self,
        available: [f32; 2],
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let playback = self.embedded_player()?;
        let BackgroundSurface::Embedded { focus, resize } = &playback.surface else {
            return None;
        };
        let size = Size::new(available, self.settings.scale());
        let width = resize.width(size, self.settings.media.mini_player_width);
        let height = width / player::ASPECT_RATIO;
        let MiniPlayerContent { stage, notice, playback } = match &playback.route {
            Route::Detail { view, .. } => view.read(cx).mini_player([width, height], window, cx),
            Route::Live { view, .. } => view.read(cx).mini_player([width, height], window, cx),
            _ => unreachable!(),
        };
        let label = match playback {
            Some(MiniPlayerToggle::Pause) => "暂停",
            Some(MiniPlayerToggle::Resume) | None => "继续播放",
        };
        let accent = rgb(self.palette(window).accent);
        let button = |id, icon, label| {
            player::icon_button(id, icon, label, cx)
                .bg(rgb(color::STRIP).opacity(0.60))
                .text_color(rgb(color::INK).opacity(0.90))
        };
        Some(
            div()
                .id("embedded-player")
                .absolute()
                .right(px(INSET))
                .bottom(px(INSET))
                .w(px(width))
                .h(px(height))
                .flex()
                .flex_col()
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(color::BORDER))
                .bg(rgb(color::CANVAS))
                .text_color(rgb(color::INK))
                .shadow_md()
                .occlude()
                .on_scroll(|_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .track_focus(focus)
                .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                    view.close_embedded_player(window, cx);
                }))
                .children(resize.events(size, cx))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .overflow_hidden()
                        .child(stage)
                        .children(notice.map(|text| {
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgba(color::OVERLAY))
                                .text_sm()
                                .child(text)
                        }))
                        .child(
                            Button::new("mini-player-picture")
                                .absolute()
                                .inset_0()
                                .accessibility_label(label)
                                .disabled(playback.is_none())
                                .when(playback.is_some(), |picture| picture.cursor_pointer())
                                .focus_visible(move |picture| picture.border_1().border_color(accent))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.toggle_background_player(window, cx);
                                })),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_2()
                                .right_2()
                                .flex()
                                .gap_1()
                                .child(div().occlude().child(
                                    button("mini-player-restore", "expand", "返回播放页").on_click(
                                        cx.listener(|view, _, window, cx| {
                                            view.restore_background_player(window, cx);
                                        }),
                                    ),
                                ))
                                .child(div().occlude().child(
                                    button("mini-player-close", "xmark", "关闭小窗并停止播放").on_click(
                                        cx.listener(|view, _, window, cx| {
                                            view.close_embedded_player(window, cx);
                                        }),
                                    ),
                                )),
                        )
                        .child(resize.grip(size, width, accent, cx)),
                ),
        )
    }
}
