use std::time::Duration;

use gpui_kit::{
    App, Context, Entity, EventEmitter, FontWeight, Window,
    base::input::InputState,
    component::{Icon, Sizable, button::Button, input::Input},
    div,
    prelude::*,
    px, rgb,
};

use crate::ui::{self, Palette};
pub use ui_core::shutdown::{Action, Expired};
use ui_core::shutdown::{State, custom_duration, remaining};

pub struct Timer {
    state: State,
    action: Action,
    wait: bool,
    live: bool,
    palette: Palette,
    custom: Entity<InputState>,
    error: Option<&'static str>,
}

impl EventEmitter<Expired> for Timer {}

pub fn init(window: &mut Window, cx: &mut App) -> Entity<Timer> {
    cx.new(|cx| Timer {
        state: State::Idle,
        action: Action::Pause,
        wait: false,
        live: false,
        palette: Palette::LIGHT,
        custom: cx.new(|cx| InputState::new(window, cx).placeholder("例如 20 或 00:20:00")),
        error: None,
    })
}

impl Timer {
    pub fn set_layout(&mut self, palette: Palette, live: bool, cx: &mut Context<Self>) {
        if self.palette == palette && self.live == live {
            return;
        }
        self.palette = palette;
        self.live = live;
        cx.notify();
    }

    pub fn waiting_for_end(&self) -> bool {
        matches!(self.state, State::Waiting(_))
    }

    pub fn finish_waiting(&mut self, cx: &mut Context<Self>) -> bool {
        let State::Waiting(action) = self.state else {
            return false;
        };
        self.cancel(cx);
        if action == Action::Quit {
            cx.defer(|cx| cx.quit());
        }
        true
    }

    pub fn cancel_waiting(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.state, State::Waiting(_)) {
            return false;
        }
        self.cancel(cx);
        true
    }

    pub fn wait_for_end(&mut self, action: Action, cx: &mut Context<Self>) {
        self.state = State::Waiting(action);
        self.error = None;
        cx.notify();
    }

    pub fn label(&self) -> String {
        match self.state {
            State::Idle => "定时关闭".into(),
            State::Counting { deadline, .. } => format!("定时 {}", remaining(deadline)),
            State::Waiting(_) => "等待本集结束".into(),
        }
    }

    pub fn badge(timer: &Entity<Self>, cx: &App) -> Option<Button> {
        let (label, description) = match timer.read(cx).state {
            State::Idle => return None,
            State::Counting { deadline, .. } => {
                let time = remaining(deadline);
                let description = format!("定时剩余 {time}，点击取消定时");
                (time, description)
            }
            State::Waiting(_) => ("播完本集".into(), "等待本集结束，点击取消定时".into()),
        };
        let timer = timer.downgrade();
        Some(
            ui::player::text_button("sleep-badge", label, cx)
                .small()
                .icon(Icon::empty().path("iconoir/clock.svg").size(px(14.)))
                .font_features(ui::tabular_numbers())
                .accessibility_label(description.clone())
                .tooltip(description)
                .on_click(move |_, _, cx| {
                    let _ = timer.update(cx, |timer, cx| timer.cancel(cx));
                }),
        )
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.state = State::Idle;
        self.error = None;
        cx.notify();
    }

    fn start(&mut self, duration: Duration, cx: &mut Context<Self>) {
        self.state = State::countdown(duration, !self.live, cx, |timer, cx| {
            let State::Counting { .. } = timer.state else {
                return false;
            };
            let expired = timer.state.expire(timer.action, timer.wait);
            let counting = expired.is_none();
            if let Some(event) = expired {
                cx.emit(event);
            }
            cx.notify();
            counting
        });
        self.error = None;
        cx.notify();
    }

    fn start_custom(&mut self, cx: &mut Context<Self>) {
        let value = self.custom.read(cx).value();
        if let Some(duration) = custom_duration(value.trim()) {
            self.start(duration, cx);
        } else {
            self.error = Some("请输入分钟数或 HH:MM:SS，时长须大于零且不超过 24 小时。");
            cx.notify();
        }
    }
}

impl Render for Timer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let off = matches!(self.state, State::Idle);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(rgb(palette.surface))
            .text_color(rgb(palette.ink))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(self.label()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children([(Action::Pause, "暂停播放"), (Action::Quit, "关闭应用")].map(
                        |(action, label)| {
                            ui::button(label, label, self.action == action).on_click(cx.listener(
                                move |timer, _, _, cx| {
                                    timer.action = action;
                                    if let State::Waiting(current) = &mut timer.state {
                                        *current = action;
                                    }
                                    cx.notify();
                                },
                            ))
                        },
                    ))
                    .when(!self.live, |row| {
                        row.child(ui::button("sleep-finish", "到时等本集播完", self.wait).on_click(
                            cx.listener(|timer, _, _, cx| {
                                timer.wait = !timer.wait;
                                cx.notify();
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        ui::button("sleep-cancel", if off { "关闭" } else { "取消定时" }, off)
                            .on_click(cx.listener(|timer, _, _, cx| timer.cancel(cx))),
                    )
                    .when(!self.live, |row| {
                        row.child(
                            ui::button(
                                "sleep-until-end",
                                "播完本集",
                                matches!(self.state, State::Waiting(_)),
                            )
                            .on_click(cx.listener(|timer, _, _, cx| {
                                timer.wait_for_end(timer.action, cx);
                            })),
                        )
                    })
                    .children([15_u64, 30, 60].map(|minutes| {
                        ui::button(("sleep-preset", minutes), &format!("{minutes} 分钟"), false)
                            .on_click(cx.listener(move |timer, _, _, cx| {
                                timer.start(Duration::from_mins(minutes), cx);
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .w(px(195.))
                            .child(Input::new(&self.custom).accessibility_id("sleep-duration")),
                    )
                    .child(
                        ui::button("sleep-start-custom", "开始自定义计时", false)
                            .on_click(cx.listener(|timer, _, _, cx| timer.start_custom(cx))),
                    ),
            )
            .children(
                self.error
                    .map(|error| div().text_sm().text_color(rgb(palette.accent)).child(error)),
            )
    }
}
