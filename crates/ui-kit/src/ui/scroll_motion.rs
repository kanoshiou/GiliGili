use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, DispatchPhase, ElementId, List, ListState, Pixels, RenderOnce, ScrollDelta, ScrollEvent,
    ScrollHandle, ScrollSource, TouchPhase, Window, canvas, component::scroll::ScrollbarHandle,
    prelude::*, px,
};

const INITIAL_FRACTION: f32 = 0.18;
const DECAY_SECONDS: f32 = 0.035;
const MAX_LAG: Pixels = px(96.);
const SETTLED: Pixels = px(0.125);

#[derive(Clone, Copy)]
struct Glide {
    position: Pixels,
    target: Pixels,
    remaining: Pixels,
    last: Instant,
}

impl Glide {
    fn advance(&mut self, now: Instant, interval: Option<Duration>) {
        let elapsed = now.saturating_duration_since(self.last);
        let step = interval
            .filter(|period| elapsed.abs_diff(*period) <= *period / 4)
            .unwrap_or(elapsed);
        self.last += step;
        self.remaining = self.remaining * (-step.as_secs_f32() / DECAY_SECONDS).exp();
        self.position = if self.remaining.abs() <= SETTLED {
            self.target
        } else {
            self.target - self.remaining
        };
    }
}

#[derive(Default)]
pub(super) struct Motion {
    glide: Cell<Option<Glide>>,
    scheduled: Cell<bool>,
}

impl Motion {
    pub(super) fn bind(id: ElementId, window: &mut Window) -> Rc<Self> {
        window.with_global_id(id, |id, window| {
            window.with_element_state(id, |motion: Option<Rc<Self>>, _| {
                let motion = motion.unwrap_or_default();
                (motion.clone(), motion)
            })
        })
    }

    pub(super) fn interrupt(&self, event: &ScrollEvent) {
        if let Some(glide) = self.glide.get()
            && (event.delta.precise()
                || event.touch_phase == TouchPhase::Cancelled
                || event.delta.pixel_delta(px(1.)).y * (glide.target - glide.position).signum() < px(0.))
        {
            self.glide.set(None);
        }
    }

    pub(super) fn input(
        &self,
        position: Pixels,
        delta: Pixels,
        max: Pixels,
        wheel: Option<Instant>,
        chain: bool,
    ) -> (Pixels, Option<Pixels>) {
        let previous = self.glide.take().filter(|g| {
            wheel.is_some() && g.position == position && (g.target - position) * delta.signum() > px(0.)
        });
        let start = previous.map_or(position, |g| g.target).clamp(-max, Pixels::ZERO);
        let target = (start + delta).clamp(-max, Pixels::ZERO);
        if chain && target != start + delta {
            return (target, Some(target - start));
        }
        let Some(now) = wheel else {
            return (target, None);
        };
        let immediate = (target - start) * INITIAL_FRACTION;
        let lag = (target - position - immediate).clamp(-MAX_LAG, MAX_LAG);
        if lag.abs() <= SETTLED {
            return (target, None);
        }
        let position = target - lag;
        self.glide.set(Some(Glide {
            position,
            target,
            remaining: lag,
            last: previous.map_or(now, |g| g.last),
        }));
        (position, None)
    }

    pub(super) fn schedule(
        self: &Rc<Self>,
        scroll: impl ScrollbarHandle,
        view: gpui_kit::EntityId,
        window: &Window,
    ) {
        if self.glide.get().is_none() || self.scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        window.on_next_frame(move |window, cx| {
            let Some(motion) = weak.upgrade() else { return };
            motion.scheduled.set(false);
            let Some(mut glide) = motion.glide.take() else {
                return;
            };
            let mut offset = scroll.offset();
            if offset.y != glide.position {
                return;
            }
            let target = glide.target.clamp(-maximum(&scroll), Pixels::ZERO);
            if target != glide.target {
                glide.target = target;
                glide.remaining = target - offset.y;
            }
            if cx.reduce_motion() {
                glide.position = glide.target;
            } else {
                glide.advance(cx.background_executor().now(), window.refresh_interval(cx));
            }
            if glide.position != offset.y {
                offset.y = glide.position;
                scroll.set_offset(offset);
                cx.notify(view);
            }
            if glide.position != glide.target {
                motion.glide.set(Some(glide));
                motion.schedule(scroll, view, window);
            }
        });
    }
}

fn maximum(scroll: &impl ScrollbarHandle) -> Pixels {
    (scroll.content_size().height - scroll.viewport_bounds().size.height).max(Pixels::ZERO)
}

pub(super) fn wheel_time(event: &ScrollEvent, cx: &App) -> Option<Instant> {
    (matches!(event.delta, ScrollDelta::Lines(_))
        && matches!(event.source, ScrollSource::Wheel | ScrollSource::Pointer)
        && event.touch_phase == TouchPhase::Moved
        && !event.modifiers.modified()
        && !cx.reduce_motion())
    .then(|| cx.background_executor().now())
}

pub(super) fn observe(
    id: ElementId,
    scroll: &ScrollHandle,
    consumed: Option<Rc<Cell<Pixels>>>,
) -> impl IntoElement + use<> {
    let scroll = scroll.clone();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let motion = Motion::bind((id, "wheel").into(), window);
            let view = window.current_view();
            let mut previous = scroll.offset().y;
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    previous = scroll.offset().y;
                    motion.interrupt(event);
                    if let Some(consumed) = &consumed {
                        consumed.set(Pixels::ZERO);
                    }
                    return;
                }
                let mut offset = scroll.offset();
                if offset.y == previous {
                    return;
                }
                let delta = offset.y - previous;
                let delta = if let Some(consumed) = &consumed {
                    delta - consumed.get().clamp(delta.min(px(0.)), delta.max(px(0.)))
                } else {
                    delta
                };
                let max = scroll.max_offset().y;
                let (y, _) = motion.input(previous, delta, max, wheel_time(event, cx), false);
                if y != offset.y {
                    offset.y = y;
                    scroll.set_offset(offset);
                }
                motion.schedule(scroll.clone(), view, window);
            });
        },
    )
    .absolute()
}

pub(super) fn routed_list<F: Fn(&ScrollEvent, bool, &mut Window, &mut App) -> bool + 'static>(
    id: ElementId,
    state: &ListState,
    rows: List,
    accepts: F,
) -> impl IntoElement + use<F> {
    ScrollingList { id, state: state.clone(), rows, accepts }
}

#[derive(IntoElement)]
struct ScrollingList<F: Fn(&ScrollEvent, bool, &mut Window, &mut App) -> bool + 'static> {
    id: ElementId,
    state: ListState,
    rows: List,
    accepts: F,
}

impl<F> RenderOnce for ScrollingList<F>
where
    F: Fn(&ScrollEvent, bool, &mut Window, &mut App) -> bool + 'static,
{
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let motion = Motion::bind((self.id, "wheel").into(), window);
        let view = window.current_view();
        let state = self.state;
        let notified = Cell::new(false);
        self.rows.with_scroll_routing(move |event, hit, window, cx| {
            motion.interrupt(event);
            if !(self.accepts)(event, hit, window, cx) {
                return false;
            }
            let delta = event.delta.pixel_delta(px(20.)).y;
            if delta == Pixels::ZERO {
                return false;
            }
            let mut offset = state.offset();
            let (next, _) = motion.input(
                offset.y,
                delta,
                state.max_offset_for_scrollbar().y,
                wheel_time(event, cx),
                false,
            );
            if next != offset.y {
                offset.y = next;
                state.set_offset(offset);
            }
            if !notified.replace(true) {
                cx.notify(view);
            }
            motion.schedule(state.clone(), view, window);
            false
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        Context, ListAlignment, PlatformInput, Render, TestAppContext, TestDispatcher, div, point,
    };

    #[test]
    fn wheel_bursts_bound_lag_and_reverse_from_the_visible_position() {
        let now = Instant::now();
        let motion = Motion::default();
        let mut y = px(0.);
        for tick in 1..=80 {
            let (next, _) = motion.input(y, px(-20.), px(2400.), Some(now), false);
            assert!(next < y);
            assert!(next - px(-20. * tick as f32) <= MAX_LAG);
            y = next;
        }
        let (reversed, _) = motion.input(y, px(20.), px(2400.), Some(now), false);
        assert!(reversed > y);
        let mut glide = motion.glide.get().unwrap();
        glide.advance(now + Duration::from_millis(400), None);
        assert_eq!(glide.position, y + px(20.));
        assert_eq!(motion.input(reversed, px(5.), px(2400.), None, false).0, reversed + px(5.));
        assert!(motion.glide.get().is_none());
    }

    #[test]
    fn crossing_a_nested_edge_accounts_for_the_distance_already_in_flight() {
        let now = Instant::now();
        let motion = Motion::default();
        let (y, used) = motion.input(px(-50.), px(-40.), px(100.), Some(now), true);
        assert!(y > px(-90.) && y < px(-50.) && used.is_none());
        let (y, used) = motion.input(y, px(-40.), px(100.), Some(now), true);
        assert_eq!((y, used), (px(-100.), Some(px(-10.))));
        assert!(motion.glide.get().is_none());
    }

    #[test]
    fn decay_tracks_refresh_ticks_through_jitter_and_missed_frames() {
        let start = Instant::now();
        for hz in [60., 120., 144., 165.] {
            let interval = Duration::from_secs_f64(1. / hz);
            let mut glide = Glide {
                position: px(0.),
                target: px(-96.),
                remaining: px(-96.),
                last: start,
            };
            let mut previous = MAX_LAG;
            for tick in 1..=8 {
                let ideal = start + interval * tick;
                let jitter = interval / 6;
                let now = if tick % 2 == 0 {
                    ideal + jitter
                } else {
                    ideal - jitter
                };
                let before = glide.position;
                glide.advance(now, Some(interval));
                let speed = before - glide.position;
                assert!(speed > px(0.) && speed < previous);
                assert_eq!(glide.last, ideal);
                previous = speed;
            }
            let later = start + Duration::from_millis(175);
            glide.advance(later, Some(interval));
            assert!((glide.position - px(-96. * (1. - (-5_f32).exp()))).abs() < px(0.001));
            glide.advance(start + Duration::from_millis(350), Some(interval));
            assert_eq!(glide.position, glide.target);
        }
    }

    fn event(source: ScrollSource, delta: ScrollDelta) -> PlatformInput {
        PlatformInput::Scroll(ScrollEvent {
            position: point(px(60.), px(60.)),
            source,
            delta,
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        })
    }

    #[test]
    fn precise_list_input_preserves_subpixels_and_reversal_within_one_frame() {
        struct Rows(ListState);
        impl Render for Rows {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().flex().size(px(240.)).child(crate::ui::virtual_list(
                    "rows",
                    &self.0,
                    cx,
                    |_, _, _| Some(div().h(px(48.)).into_any_element()),
                ))
            }
        }
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let list = ListState::new(100, ListAlignment::Top, px(300.));
        let (_, cx) = app.add_window_view(|_, _| Rows(list.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            for dy in [-18., -12., 4., 0.25] {
                window.dispatch_event(
                    event(ScrollSource::Trackpad, ScrollDelta::Pixels(point(px(0.), px(dy)))),
                    cx,
                );
            }
            assert_eq!(list.offset().y, px(-25.75));
            window.dispatch_event(
                event(ScrollSource::TrackpadMomentum, ScrollDelta::Pixels(point(px(0.), px(0.5)))),
                cx,
            );
            assert_eq!(list.offset().y, px(-25.25));
        });
    }

    #[test]
    fn one_frame_callback_drives_a_burst_and_respects_external_position_changes() {
        struct Page(ScrollHandle);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .size(px(240.))
                    .child(crate::ui::scroll_area_without_scrollbar(
                        &self.0,
                        div().id("body").child(div().h(px(4000.))),
                    ))
            }
        }
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let clock = app.executor();
        let page = ScrollHandle::new();
        let (_, cx) = app.add_window_view(|_, _| Page(page.clone()));
        cx.run_until_parked();
        let before = cx.update(|window, cx| {
            for _ in 0..10 {
                window
                    .dispatch_event(event(ScrollSource::Wheel, ScrollDelta::Lines(point(0., -1.))), cx);
            }
            page.offset().y
        });
        assert!(before < px(0.));
        clock.advance_clock(Duration::from_millis(8));
        cx.update(|window, cx| {
            assert_eq!(window.simulate_next_frame(cx), 1);
            assert!(page.offset().y < before);
            page.set_offset(point(px(0.), px(-12.)));
            assert_eq!(window.simulate_next_frame(cx), 1);
            assert_eq!(page.offset().y, px(-12.));
            assert_eq!(window.simulate_next_frame(cx), 0);
            cx.set_reduce_motion(true);
            window.dispatch_event(event(ScrollSource::Wheel, ScrollDelta::Lines(point(0., 1.))), cx);
            assert_eq!(page.offset().y, Pixels::ZERO);
            assert_eq!(window.simulate_next_frame(cx), 0);
        });
    }
}
