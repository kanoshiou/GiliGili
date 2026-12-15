use gpui_kit::{
    Context, CursorStyle, Div, MouseButton, MouseMoveEvent, SharedString, Window, div, prelude::*, px,
};
use media_core::playback::SubtitleOptions;

use media_core::playback::Status;

use super::{DetailView, Drag, caption};

impl DetailView {
    pub(crate) fn subtitle_overlay(
        &self,
        status: &Status,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let text = SharedString::from(self.subtitles.status(status)?.subtitle_text.as_ref()?.clone());
        if self.subtitles.active.is_none() || self.media.audio_only {
            return None;
        }
        let style = self.options.subtitles;
        let margin = self
            .subtitles
            .drag
            .as_ref()
            .map_or(style.bottom_margin, |drag| drag.margin);
        let caption = caption(text, style, self.is_player_fullscreen(window), 1.).when(
            style.draggable && !self.controls_locked(window),
            |caption| {
                caption.cursor(CursorStyle::ResizeUpDown).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                        window.focus(&view.focus, cx);
                        view.subtitles.drag = Some(Drag {
                            origin: event.position.y,
                            start_margin: view.options.subtitles.bottom_margin,
                            margin: view.options.subtitles.bottom_margin,
                        });
                        view.refresh_controls(window, cx);
                        cx.stop_propagation();
                    }),
                )
            },
        );
        Some(
            div()
                .flex()
                .justify_center()
                .mx(px(f32::from(style.side_margin)))
                .mb(px(f32::from(margin)))
                .child(caption),
        )
    }

    pub(crate) fn move_subtitle(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_subtitle_drag(cx);
            return;
        }
        let Some(drag) = &mut self.subtitles.drag else {
            return;
        };
        let offset = f32::from(drag.origin - event.position.y);
        let margin = (f32::from(drag.start_margin) + offset)
            .clamp(0., f32::from(SubtitleOptions::MAX_MARGIN))
            .round() as u16;
        if drag.margin != margin {
            drag.margin = margin;
            cx.notify();
        }
    }

    pub(crate) fn finish_subtitle_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.subtitles.drag.take()
            && drag.margin != drag.start_margin
        {
            self.edit_options(cx, |options| options.subtitles.bottom_margin = drag.margin);
        }
    }
}
