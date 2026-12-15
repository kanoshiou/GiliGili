use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{App, Canvas, ListState, Pixels, canvas, fill, linear_color_stop, linear_gradient, px, rgb};

use super::{EdgeHandoff, PendingEdges, list_handoff};
use crate::ui::Palette;

const ATTACK: Duration = Duration::from_millis(52);
const RELEASE: Duration = Duration::from_millis(188);
const GLOW_HEIGHT: Pixels = px(28.);
const MIN_TRAVEL: f32 = 8.;
const MAX_TRAVEL: f32 = 12.;
const FULL_IMPACT_DELTA: f32 = 80.;

#[derive(Clone, Default)]
pub struct Overscroll(Rc<Cell<State>>);

#[derive(Clone, Copy, Default)]
struct State {
    motion: Option<Pixels>,
    impact: Option<Impact>,
}

#[derive(Clone, Copy)]
struct Impact {
    start: Instant,
    delta: Pixels,
}

impl State {
    fn update(&mut self, now: Instant, edge: impl FnOnce(Pixels) -> bool) -> Option<Impact> {
        if let Some(delta) = self.motion.take() {
            if !edge(delta) {
                self.impact = None;
            } else if self.impact.is_none_or(|hit| (hit.delta > px(0.)) != (delta > px(0.))) {
                self.impact = Some(Impact { start: now, delta });
            }
        }
        self.impact
    }
}

impl Impact {
    fn sample(self, now: Instant, reduced: bool) -> Option<(Pixels, f32)> {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= ATTACK + RELEASE {
            return None;
        }
        let strength = if elapsed < ATTACK {
            let t = elapsed.as_secs_f32() / ATTACK.as_secs_f32();
            1. - (1. - t).powi(2)
        } else {
            let t = (elapsed - ATTACK).as_secs_f32() / RELEASE.as_secs_f32();
            (1. - t).powi(2) * (1. + 2. * t)
        };
        let travel = if reduced {
            px(0.)
        } else {
            let delta = f32::from(self.delta);
            let speed = (delta.abs() / FULL_IMPACT_DELTA).min(1.);
            let amplitude = MIN_TRAVEL + (MAX_TRAVEL - MIN_TRAVEL) * speed;
            px(delta.signum() * amplitude * strength)
        };
        Some((travel, strength * if reduced { 0.10 } else { 0.17 }))
    }
}

impl Overscroll {
    pub(super) fn record(&self, delta: Pixels) {
        if delta != Pixels::ZERO {
            self.0.set(State { motion: Some(delta), ..self.0.get() });
        }
    }

    pub fn frame(
        &self,
        list: &ListState,
        pending: PendingEdges,
        palette: Palette,
        cx: &App,
    ) -> (Pixels, Option<Canvas<()>>) {
        let mut state = self.0.get();
        if state.motion.is_none() && state.impact.is_none() {
            return (Pixels::ZERO, None);
        }
        let now = cx.background_executor().now();
        let impact = state.update(now, |delta| {
            matches!(list_handoff(list, pending, delta), Some(EdgeHandoff::OnNewIntent))
        });
        self.0.set(state);
        let Some(hit) = impact else {
            return (Pixels::ZERO, None);
        };
        let Some((travel, opacity)) = hit.sample(now, cx.reduce_motion()) else {
            return (Pixels::ZERO, None);
        };
        let top = hit.delta > Pixels::ZERO;
        let glow = canvas(
            |_, _, _| (),
            move |mut bounds, (), window, _| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                window.request_animation_frame();
                let height = bounds.size.height.min(GLOW_HEIGHT);
                if !top {
                    bounds.origin.y += bounds.size.height - height;
                }
                bounds.size.height = height;
                let tint = rgb(palette.accent);
                let gradient = linear_gradient(
                    if top { 180. } else { 0. },
                    linear_color_stop(tint.opacity(opacity), 0.),
                    linear_color_stop(tint.opacity(0.), 1.),
                );
                window.paint_quad(fill(bounds, gradient));
            },
        );
        (travel, Some(glow))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impact_is_bounded_and_settles_at_both_edges() {
        let start = Instant::now();
        for delta in [px(-900.), px(-1.), px(1.), px(900.)] {
            let hit = Impact { start, delta };
            assert_eq!(hit.sample(start, false), Some((px(0.), 0.)));
            let (peak, alpha) = hit.sample(start + ATTACK, false).unwrap();
            assert_eq!(peak > px(0.), delta > px(0.));
            assert!((px(8.)..=px(12.)).contains(&peak.abs()));
            let (travel, fading) = hit.sample(start + ATTACK + RELEASE / 2, false).unwrap();
            assert!(travel.abs() < peak.abs() && fading < alpha);
            assert!(hit.sample(start + ATTACK + RELEASE, false).is_none());
            let (still, glow) = hit.sample(start + ATTACK, true).unwrap();
            assert_eq!(still, px(0.));
            assert!(glow > 0. && glow < alpha);
        }
    }

    #[test]
    fn one_bounce_per_edge_until_motion_returns_to_the_list() {
        let start = Instant::now();
        let mut state = State { motion: Some(px(-25.)), ..Default::default() };
        assert!(state.update(start, |_| false).is_none());
        state.motion = Some(px(-20.));
        let hit = state.update(start, |_| true).unwrap();
        for elapsed in [ATTACK, ATTACK + RELEASE, Duration::from_secs(1)] {
            state.motion = Some(px(-4.));
            let current = state.update(start + elapsed, |_| true).unwrap();
            assert_eq!(current.start, hit.start);
        }
        let later = start + Duration::from_secs(2);
        state.motion = Some(px(30.));
        assert!(state.update(later, |_| false).is_none());
        state.motion = Some(px(-30.));
        assert_eq!(state.update(later, |_| true).unwrap().start, later);
    }
}
