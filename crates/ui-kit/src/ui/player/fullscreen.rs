use std::time::Duration;

use chrono::{DateTime, Local};
use gpui_kit::{
    Context, Div, FontWeight, SharedString, Subscription, Task, Window, black,
    component::button::Button, div, linear_color_stop, linear_gradient, prelude::*, px, white,
};

use crate::ui;

pub const FULLSCREEN_HEADER_HEIGHT: f32 = 44.;
const MINUTE_MILLIS: i64 = 60_000;

struct Clock {
    time: SharedString,
    tick: Option<Task<()>>,
    _visibility: Subscription,
}

impl Clock {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut clock = Self {
            time: time_label(Local::now()),
            tick: None,
            _visibility: cx.observe_window_visibility(window, |clock, visibility, _, cx| {
                if visibility.is_visible() {
                    clock.schedule(cx);
                    cx.notify();
                } else {
                    clock.tick = None;
                }
            }),
        };
        if window.is_visible() {
            clock.schedule(cx);
        }
        clock
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        let now = Local::now();
        self.time = time_label(now);
        let delay = until_next_minute(now);
        self.tick = Some(cx.spawn(async move |clock, cx| {
            cx.background_executor().timer(delay).await;
            let _ = clock.update(cx, |clock, cx| {
                clock.schedule(cx);
                cx.notify();
            });
        }));
    }
}

fn time_label(at: DateTime<Local>) -> SharedString {
    at.format("%H:%M").to_string().into()
}

fn until_next_minute(at: DateTime<Local>) -> Duration {
    Duration::from_millis((MINUTE_MILLIS - at.timestamp_millis().rem_euclid(MINUTE_MILLIS)) as u64)
}

pub struct FullscreenHeader<'a> {
    pub title: String,
    pub owner: Option<&'a str>,
    pub marker: Option<Div>,
    pub back: Button,
    pub opacity: f32,
    pub inset: f32,
    pub right_inset: f32,
}

impl FullscreenHeader<'_> {
    pub fn render<T: 'static>(self, window: &mut Window, cx: &mut Context<T>) -> Div {
        let clock = window.use_keyed_state(("fullscreen-clock", cx.entity_id()), cx, Clock::new);
        let has_marker = self.marker.is_some();
        let title = div()
            .min_w_0()
            .truncate()
            .text_size(px(15.))
            .font_weight(FontWeight::MEDIUM)
            .child(self.title);
        let owner = self.owner.map(|owner| {
            div()
                .max_w(px(200.))
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .text_color(white().opacity(0.68))
                .child(format!("· {owner}"))
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(FULLSCREEN_HEADER_HEIGHT))
            .pl(px(self.inset))
            .pr(px(self.inset + self.right_inset))
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .opacity(self.opacity)
            .bg(linear_gradient(
                180.,
                linear_color_stop(black().opacity(0.40), 0.),
                linear_color_stop(black().opacity(0.), 1.),
            ))
            .text_color(white())
            .child(
                div().min_w_0().flex().items_center().gap_1().child(self.back).child(
                    div()
                        .min_w_0()
                        .flex()
                        .when(has_marker, |row| row.items_center())
                        .when(!has_marker, |row| row.items_baseline())
                        .gap_2()
                        .children(self.marker)
                        .child(title)
                        .children(owner),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_features(ui::tabular_numbers())
                    .text_color(white().opacity(0.68))
                    .child(clock.read(cx).time.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Timelike};

    use super::*;

    #[test]
    fn clock_uses_local_hours_and_updates_on_the_minute() {
        let now = Local.timestamp_nanos(59_750_000_000);
        assert_eq!(until_next_minute(now), Duration::from_millis(250));
        let time = time_label(now);
        assert_eq!(time.as_ref(), format!("{:02}:{:02}", now.hour(), now.minute()));
    }
}
