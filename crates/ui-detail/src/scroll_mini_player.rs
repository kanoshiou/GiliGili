use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    App, Bounds, Context, CursorStyle, Div, DragMoveEvent, Empty, EntityId, Pixels, Point, Render,
    ScrollHandle, Size, Stateful, Window, div, point, prelude::*, px, rgb, size,
};

use ui_core::playback::FrameOutput;
use ui_kit::ui::player::{MiniPlayerToggle, frame::render_frame};

use ui_kit::ui::{player, theme::player as color};

use super::{DetailView, Playback};

const INSET: Pixels = px(12.);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Visibility {
    #[default]
    Inline,
    Floating,
    Dismissed,
}

#[derive(Default)]
pub(super) struct ScrollMiniPlayer {
    visibility: Rc<Cell<Visibility>>,
    position: Option<Point<Pixels>>,
}

impl ScrollMiniPlayer {
    pub(super) fn observe_stage(
        &self,
        scroll: &ScrollHandle,
    ) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let scroll = scroll.clone();
        let visibility = self.visibility.clone();
        move |bounds, window, _| {
            let previous = visibility.get();
            let next = if bounds.center().y > scroll.bounds().top() {
                Visibility::Inline
            } else if previous == Visibility::Inline {
                Visibility::Floating
            } else {
                previous
            };
            if visibility.replace(next) != next {
                window.request_animation_frame();
            }
        }
    }
}

struct MiniPlayerDrag {
    owner: EntityId,
    grab: Rc<Cell<Point<Pixels>>>,
}

struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

fn clamp_position(
    position: Point<Pixels>,
    viewport: Size<Pixels>,
    player: Size<Pixels>,
) -> Point<Pixels> {
    point(
        position
            .x
            .clamp(INSET, (viewport.width - player.width - INSET).max(INSET)),
        position
            .y
            .clamp(INSET, (viewport.height - player.height - INSET).max(INSET)),
    )
}

impl DetailView {
    pub(super) fn render_scroll_mini_player(
        &self,
        width: f32,
        scale: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.media_prefs.scroll_mini_player
            || self.media.audio_only
            || self.player_window.shows_placeholder()
            || self.scroll_mini_player.visibility.get() != Visibility::Floating
            || self.frame.read(cx).current.is_none()
        {
            return None;
        }
        let Playback::Active { player, status, .. } = &self.playback else {
            return None;
        };
        let playback = self.mini_player_toggle()?;
        let viewport = size(px(width), self.scroll.bounds().size.height);
        let width = (viewport.width * 0.48)
            .min(px(300. * scale))
            .min((viewport.height - 2. * INSET) * player::ASPECT_RATIO);
        if width < px(120.) {
            return None;
        }
        let player_size = size(width, width / player::ASPECT_RATIO);
        let placement = self.scroll_mini_player.position.unwrap_or_else(|| {
            point(viewport.width - player_size.width, viewport.height - player_size.height)
        });
        let placement = clamp_position(placement, viewport, player_size);
        let (frame, _) = render_frame(
            player.as_ref(),
            media_core::playback::PictureFit::Auto,
            status.display_size,
            &self.frame,
            [f32::from(player_size.width), f32::from(player_size.height)],
            FrameOutput::Preserve(window),
            cx,
        );
        let (icon, label) = match playback {
            MiniPlayerToggle::Pause => ("pause", "暂停"),
            MiniPlayerToggle::Resume => ("play", "继续播放"),
        };
        let button = |id, icon, label| {
            player::icon_button(id, icon, label, cx)
                .bg(rgb(color::STRIP).opacity(0.75))
                .text_color(rgb(color::INK))
        };
        let drag = MiniPlayerDrag { owner: cx.entity_id(), grab: Rc::default() };
        Some(
            div()
                .id("video-scroll-mini-player")
                .absolute()
                .left(placement.x)
                .top(placement.y)
                .w(player_size.width)
                .h(player_size.height)
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(color::BORDER))
                .bg(rgb(color::CANVAS))
                .shadow_md()
                .block_mouse_except_scroll()
                .on_drag_move(cx.listener(move |view, event: &DragMoveEvent<MiniPlayerDrag>, _, cx| {
                    let drag = event.drag(cx);
                    if drag.owner != cx.entity_id() {
                        return;
                    }
                    let position =
                        event.event.position - (event.bounds.origin - placement) - drag.grab.get();
                    view.scroll_mini_player.position =
                        Some(clamp_position(position, viewport, player_size));
                    cx.notify();
                }))
                .child(frame)
                .child(
                    div()
                        .id("move-scroll-mini-player")
                        .absolute()
                        .inset_0()
                        .cursor(CursorStyle::OpenHand)
                        .on_drag(drag, |drag, grab, _, cx| {
                            drag.grab.set(grab);
                            cx.new(|_| DragPreview)
                        }),
                )
                .child(div().absolute().bottom_2().left_2().child(
                    button("scroll-mini-player-toggle", icon, label).on_click(
                        cx.listener(|view, _, window, cx| view.toggle_mini_player(window, cx)),
                    ),
                ))
                .child(
                    div()
                        .absolute()
                        .top_2()
                        .right_2()
                        .flex()
                        .gap_1()
                        .child(button("scroll-mini-player-restore", "expand", "返回主播放器").on_click(
                            cx.listener(|view, _, window, cx| {
                                view.scroll.set_offset(Default::default());
                                window.focus(&view.focus, cx);
                                cx.notify();
                            }),
                        ))
                        .child(button("scroll-mini-player-close", "xmark", "关闭迷你播放器").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.scroll_mini_player.visibility.set(Visibility::Dismissed);
                                cx.notify();
                            }),
                        )),
                ),
        )
    }
}
