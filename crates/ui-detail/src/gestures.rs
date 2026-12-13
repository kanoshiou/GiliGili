use std::time::Duration;

use gpui_kit::{ClickEvent, Context, Div, Task, Window, div, prelude::*};

use ui_core::services::LocalHistory;

use super::{DetailView, Playback, input::Direction};

const DOUBLE_CLICK_DELAY: Duration = Duration::from_millis(500);

pub(super) struct PendingStageClick {
    direction: Option<Direction>,
    _task: Task<()>,
}

impl DetailView {
    pub(super) fn refresh_settings(&mut self, cx: &Context<Self>) {
        match cx
            .global::<LocalHistory>()
            .store()
            .and_then(|store| store.playback_settings().map_err(|error| error.to_string()))
        {
            Ok(settings) => {
                self.settings = settings;
                self.settings_error = None;
            }
            Err(error) => self.settings_error = Some(format!("无法读取播放设置。{error}")),
        }
    }

    pub(super) fn stage_clicks(&self, cx: &Context<Self>) -> Div {
        div().absolute().inset_0().flex().children(
            [Some(Direction::Backward), None, Some(Direction::Forward)]
                .into_iter()
                .enumerate()
                .map(|(index, direction)| {
                    div().id(("video-stage", index)).h_full().flex_1().on_click(cx.listener(
                        move |view, event, window, cx| {
                            view.click_stage(direction, event, window, cx);
                        },
                    ))
                }),
        )
    }

    fn click_stage(
        &mut self,
        direction: Option<Direction>,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.standard_click() || self.controls_locked(window) || self.speed_hold.applied() {
            return;
        }
        let double_click = matches!(event, ClickEvent::Mouse(mouse) if mouse.up.click_count == 2);
        if double_click && self.pending_stage_click.is_none() {
            return;
        }
        if let Some(pending) = self.pending_stage_click.take() {
            if double_click {
                let seek_direction = direction.filter(|direction| {
                    Some(*direction) == pending.direction
                        && matches!(self.playback, Playback::Active { .. })
                });
                if let Some(direction) = seek_direction {
                    let seconds = match direction {
                        Direction::Backward => -self.settings.seek_seconds,
                        Direction::Forward => self.settings.seek_seconds,
                    };
                    self.seek(seconds, cx);
                } else {
                    self.toggle_fullscreen(window, cx);
                }
                return;
            }
            self.toggle(window, cx);
        }
        if self.media.audio_only || !matches!(event, ClickEvent::Mouse(_)) {
            self.toggle(window, cx);
            return;
        }
        self.pending_stage_click = Some(PendingStageClick {
            direction,
            _task: cx.spawn_in(window, async move |view, cx| {
                cx.background_executor().timer(DOUBLE_CLICK_DELAY).await;
                let _ = view.update_in(cx, |view, window, cx| {
                    view.pending_stage_click.take();
                    if !view.controls_locked(window) && !view.speed_hold.applied() {
                        view.toggle(window, cx);
                    }
                });
            }),
        });
    }
}
