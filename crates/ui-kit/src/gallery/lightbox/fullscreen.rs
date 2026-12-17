use std::sync::Arc;
use crate::ui::player::overlay::Visibility;

use gpui_kit::{
    AnyWindowHandle, App, Context, Global, Pixels, Point, Task, Window, WindowBounds, WindowDecorations,
    WindowOptions, component::WindowExt, prelude::*, px,
};

use super::{Lightbox, OpenLightbox, Origin, Presentation};

struct FullscreenWindow(Option<AnyWindowHandle>);

impl Global for FullscreenWindow {}

#[derive(Default)]
pub(super) struct Controls {
    pub(super) visibility: Visibility,
    timer: Option<Task<()>>,
    edge: isize,
}

impl Controls {
    pub(super) fn near_edge(&self, step: isize) -> bool {
        self.edge == step
    }

    pub(super) fn moved(&mut self, point: Point<Pixels>, window: &Window, cx: &mut Context<Lightbox>) {
        let size = window.viewport_size();
        let edge = if point.x < px(90.) {
            -1
        } else if point.x > size.width - px(90.) {
            1
        } else {
            0
        };
        let pinned = point.y < px(44.)
            || point.y > size.height - px(72.)
            || (edge != 0 && (point.y - size.height / 2.).abs() < px(28.));
        if self.edge != edge {
            self.edge = edge;
            cx.notify();
        }
        self.update(pinned, true, cx);
    }

    fn update(&mut self, pinned: bool, reveal: bool, cx: &mut Context<Lightbox>) {
        let now = cx.background_executor().now();
        let shown = self.visibility.shown();
        self.visibility = self.visibility.update(pinned, reveal, now);
        if shown != self.visibility.shown() {
            cx.notify();
        }
        if let Visibility::Grace(deadline) = self.visibility {
            if self.timer.is_none() {
                let delay = deadline.saturating_duration_since(now);
                self.timer = Some(cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = view.update(cx, |view, cx| {
                        if let Presentation::Fullscreen(controls) = &mut view.presentation {
                            controls.timer = None;
                            controls.update(false, false, cx);
                        }
                    });
                }));
            }
        } else {
            self.timer = None;
        }
    }
}

impl Lightbox {
    pub(in crate::gallery) fn open_fullscreen(open: OpenLightbox, window: &Window, cx: &mut App) {
        Self::present_fullscreen(open, None, window, cx);
    }

    pub(super) fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.presentation, Presentation::Fullscreen(_)) {
            window.remove_window();
            return;
        }
        self.stop_motion(cx);
        let (open, origin) = self.origin(cx);
        Self::present_fullscreen(open, Some(origin), window, cx);
        cx.notify();
    }

    fn present_fullscreen(open: OpenLightbox, from: Option<Origin>, window: &Window, cx: &mut App) {
        if let Some(active) = cx.try_global::<FullscreenWindow>() {
            if let Some(handle) = active.0 {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            return;
        }
        let display = window.display(cx);
        let bounds = display
            .as_ref()
            .map_or_else(|| window.bounds(), |display| display.bounds());
        let options = WindowOptions {
            display_id: display.map(|display| display.id()),
            window_bounds: Some(WindowBounds::Fullscreen(bounds)),
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            is_minimizable: false,
            ..Default::default()
        };
        let parent = window.window_handle();
        let (initial, source) =
            from.map_or((None, None), |origin| (origin.initial, Some(origin.source)));
        cx.set_global(FullscreenWindow(None));
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.set_global(FullscreenWindow(Some(window.window_handle())));
            cx.new(|cx: &mut Context<Self>| {
                let mut controls = Controls::default();
                controls.update(false, true, cx);
                let start = open.index;
                cx.on_release(move |view, cx| {
                    cx.remove_global::<FullscreenWindow>();
                    let Some(source) = source else { return };
                    let current = OpenLightbox { pictures: view.pictures.clone(), index: view.index };
                    let selected = view.photo().cloned().map(|photo| (photo, view.rotated.take()));
                    cx.defer(move |cx| {
                        let _ = parent.update(cx, |_, window, cx| {
                            let _ = source.update(cx, |view, cx| {
                                if view.index != start || !Arc::ptr_eq(&view.pictures, &current.pictures)
                                {
                                    return;
                                }
                                if current.index != start {
                                    view.reset_image(current.index, window, cx);
                                    (view.load, view.rotated) = Self::load(&current, selected, cx);
                                }
                                view.focus.focus(window, cx);
                                cx.notify();
                            });
                        });
                    });
                })
                .detach();
                Self::with_image(open, initial, Presentation::Fullscreen(controls), window, cx)
            })
        });
        cx.spawn(async move |cx| {
            if let Err(error) = opening.await {
                cx.update(|cx| {
                    if cx.has_global::<FullscreenWindow>() {
                        cx.remove_global::<FullscreenWindow>();
                    }
                    let _ = parent.update(cx, |_, window, cx| {
                        window.push_notification(format!("无法全屏查看图片。{error}"), cx);
                    });
                });
            }
        })
        .detach();
    }
}
