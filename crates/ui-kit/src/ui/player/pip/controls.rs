use gpui_kit::{
    App, Context, Div, MouseButton, Pixels, SharedString, Window,
    assets::IconName,
    base::slider::{Slider, SliderIndicator, SliderThumb, SliderTrack, SliderValue},
    component::{Sizable, Size, button::Button},
    div,
    prelude::*,
    px, relative, rgb, rgba,
};
use media_core::playback::SEEK_SECONDS;

use crate::ui;

use super::{
    MiniPlayer, PipAction, PipContent, PipExit, PipPlayback, PipSource, PipTimeline,
    geometry::{RESIZE_BORDER, RESIZE_CORNER},
};

const CONTROL_INSET: Pixels = px(10.);

impl<T: PipSource> MiniPlayer<T> {
    fn action_button(
        cx: &Context<Self>,
        id: &'static str,
        icon: &'static str,
        label: impl Into<SharedString>,
        dimmed: bool,
        action: PipAction,
    ) -> Button {
        Self::control(cx, id, icon, label, dimmed)
            .on_click(cx.listener(move |view, _, _, cx| view.action(action, cx)))
    }

    fn control(
        cx: &App,
        id: &'static str,
        icon: &'static str,
        label: impl Into<SharedString>,
        dimmed: bool,
    ) -> Button {
        ui::player::icon_button(id, icon, label, cx)
            .h(px(24.))
            .w(px(24.))
            .rounded_full()
            .when(dimmed, |button| button.text_color(rgb(ui::theme::player::INK).opacity(0.52)))
    }

    pub(super) fn timeline(
        &mut self,
        timeline: PipTimeline,
        accent: u32,
        visible: bool,
        opacity: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Slider {
        let focused = self.timeline_focus.is_focused(window);
        let expanded = visible && (self.timeline_hovered || self.scrubbing || focused);
        if !self.scrubbing && self.timeline.read(cx).value() != SliderValue::Single(timeline.fraction) {
            self.timeline
                .update(cx, |slider, cx| slider.set_value(timeline.fraction, window, cx));
        }
        let fraction = self.timeline.read(cx).percentage().end;
        let rail = if expanded { px(4.) } else { px(2.) };
        let accent = rgb(accent);
        Slider::new(&self.timeline)
            .absolute()
            .bottom(RESIZE_BORDER)
            .left(RESIZE_CORNER)
            .right(RESIZE_CORNER)
            .h(px(14.))
            .track_focus(&self.timeline_focus.clone().tab_stop(visible))
            .accessibility_label("播放进度")
            .disabled(!visible)
            .child(
                div()
                    .id("pip-progress")
                    .size_full()
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        view.timeline_hovered = *hovered;
                        cx.notify();
                    }))
                    .when(visible, |track| {
                        track.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
                    .child(
                        SliderTrack::new(&self.timeline)
                            .disabled(!visible)
                            .size_full()
                            .relative()
                            .opacity(opacity)
                            .child(
                                SliderIndicator::new(&self.timeline)
                                    .absolute()
                                    .bottom(if expanded { px(4.) } else { -RESIZE_BORDER })
                                    .w_full()
                                    .h(rail)
                                    .rounded_full()
                                    .bg(rgba(ui::theme::player::OVERLAY))
                                    .child(
                                        div().w(relative(fraction)).h_full().rounded_full().bg(accent),
                                    )
                                    .when(expanded, |track| {
                                        track.child(
                                            SliderThumb::new(&self.timeline)
                                                .absolute()
                                                .top(px(-3.))
                                                .left(relative(fraction))
                                                .ml(px(-5.))
                                                .size(px(10.))
                                                .rounded_full()
                                                .bg(rgb(ui::theme::player::INK)),
                                        )
                                    }),
                            ),
                    ),
            )
    }

    pub(super) fn controls(
        &self,
        content: &PipContent,
        opacity: f32,
        interactive: bool,
        cx: &Context<Self>,
    ) -> Div {
        let capsule = || {
            div()
                .flex()
                .items_center()
                .gap_0p5()
                .p_0p5()
                .rounded_full()
                .bg(rgb(ui::theme::player::CANVAS).opacity(0.62))
                .border_1()
                .border_color(rgb(ui::theme::player::INK).opacity(0.18))
                .shadow_sm()
                .when(interactive, |group| {
                    group.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                })
        };
        let mut right = capsule().absolute().top(CONTROL_INSET).right(CONTROL_INSET).gap_1();
        if !self.locked {
            if let Some(enabled) = content.danmaku {
                right = right.child(Self::action_button(
                    cx,
                    "pip-danmaku",
                    if enabled { "chat-lines" } else { "chat-lines-off" },
                    if enabled { "关闭弹幕" } else { "开启弹幕" },
                    !enabled,
                    PipAction::ToggleDanmaku,
                ));
            }
            if let Some(level) = content.volume {
                right = right.child(Self::action_button(
                    cx,
                    "pip-mute",
                    if level == 0 { "sound-off" } else { "sound-high" },
                    if level == 0 { "取消静音" } else { "静音" },
                    level == 0,
                    PipAction::ToggleMute,
                ));
            }
        }
        if self.locked {
            right = right.child(
                Self::control(cx, "pip-unlock", "arrow-up", "解锁", false)
                    .icon(IconName::Lock)
                    .on_click(cx.listener(|view, _, window, cx| view.toggle_control_lock(window, cx))),
            );
        } else if Self::can_pin(cx) {
            right = right.child(
                Self::control(
                    cx,
                    "pin-pip",
                    "arrow-up",
                    if self.pinned { "取消置顶" } else { "置顶" },
                    !self.pinned,
                )
                .icon(IconName::Pin)
                .on_click(cx.listener(|view, _, window, cx| view.toggle_pin(window, cx))),
            );
        }
        right = right.child(
            Self::control(cx, "return-from-pip", "external-link", "返回主窗口", false)
                .on_click(cx.listener(|view, _, window, cx| view.exit(PipExit::Return, window, cx))),
        );

        let close = capsule().absolute().top(CONTROL_INSET).left(CONTROL_INSET).child(
            Self::control(cx, "close-pip", "xmark", "关闭画中画", false)
                .on_click(cx.listener(|view, _, window, cx| view.exit(PipExit::Close, window, cx))),
        );
        let bottom = (!self.locked && (content.playback.is_some() || content.can_refresh)).then(|| {
            let skip = |id, icon, direction, delta: i32| {
                let seconds = delta.abs();
                Self::action_button(
                    cx,
                    id,
                    icon,
                    format!("{direction} {seconds} 秒"),
                    false,
                    PipAction::Skip(f64::from(delta)),
                )
                .with_size(Size::XSmall)
                .label(seconds.to_string())
                .px_0()
                .h(px(28.))
                .w(px(42.))
            };
            let mut controls = capsule().relative();
            if content.timeline.is_some() {
                controls = controls.child(skip("pip-back", "undo", "后退", -SEEK_SECONDS));
            }
            if let Some(playback) = content.playback {
                let (id, icon, label, action) = match playback {
                    PipPlayback::Playing => ("pip-play", "pause", "暂停", PipAction::PlayPause),
                    PipPlayback::Paused => ("pip-play", "play", "播放", PipAction::PlayPause),
                    PipPlayback::Retry => ("pip-retry", "refresh", "重试", PipAction::Refresh),
                    PipPlayback::Notice => {
                        ("pip-dismiss-notice", "xmark", "关闭提示", PipAction::Dismiss)
                    }
                };
                controls = controls.child(
                    Self::action_button(cx, id, icon, label, false, action)
                        .h(px(34.))
                        .w(px(34.)),
                );
            }
            if content.timeline.is_some() {
                controls = controls.child(skip("pip-forward", "redo", "快进", SEEK_SECONDS));
            }
            if content.can_refresh {
                controls = controls.child(Self::action_button(
                    cx,
                    "pip-refresh",
                    "refresh",
                    "刷新直播",
                    false,
                    PipAction::Refresh,
                ));
            }
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(19.) + RESIZE_BORDER)
                .flex()
                .justify_center()
                .child(controls)
        });
        div()
            .absolute()
            .inset_0()
            .opacity(opacity)
            .child(close)
            .child(right)
            .children(bottom)
    }
}
