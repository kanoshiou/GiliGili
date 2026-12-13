use std::time::{Duration, Instant};

use gpui_kit::{App, Task, Window};

const ROW_TIMEOUT: Duration = Duration::from_millis(140);
const STAGGER: Duration = Duration::from_millis(16);
const FADE: Duration = Duration::from_millis(160);

#[derive(Clone, Copy)]
enum Cover {
    Waiting(Option<Instant>),
    Released,
    Fading(Instant),
    Shown,
}

#[derive(Default)]
pub struct CoverReveal {
    covers: Vec<Cover>,
    next_row_at: Option<Instant>,
    wake: Option<(Instant, Task<()>)>,
}

impl CoverReveal {
    pub fn new(count: usize) -> Self {
        Self {
            covers: vec![Cover::Waiting(None); count],
            ..Self::default()
        }
    }

    pub fn resize(&mut self, count: usize) {
        self.covers.resize(count, Cover::Waiting(None));
    }

    pub fn retain_shown(&mut self, previous: impl IntoIterator<Item = Option<usize>>) {
        self.covers = previous
            .into_iter()
            .map(|index| match index.and_then(|index| self.covers.get(index)) {
                Some(Cover::Shown) => Cover::Shown,
                _ => Cover::Waiting(None),
            })
            .collect();
        self.next_row_at = None;
        self.wake = None;
    }

    pub fn trim(&mut self, removed: usize) {
        self.covers.drain(..removed.min(self.covers.len()));
    }

    pub fn tracks(&self, index: usize) -> bool {
        self.covers
            .get(index)
            .is_some_and(|cover| !matches!(cover, Cover::Shown))
    }

    pub fn frame(&mut self, now: Instant, animate: bool) -> RevealFrame<'_> {
        RevealFrame {
            reveal: self,
            now,
            animate,
            blocked: false,
            redraw: false,
            wake_at: None,
        }
    }
}

pub struct RevealFrame<'a> {
    reveal: &'a mut CoverReveal,
    now: Instant,
    animate: bool,
    blocked: bool,
    redraw: bool,
    wake_at: Option<Instant>,
}

impl RevealFrame<'_> {
    pub fn row(&mut self, indices: &[usize], availability: impl Iterator<Item = Option<bool>> + Clone) {
        let mut deadline = None;
        let mut all_ready = true;
        for (&index, ready) in indices.iter().zip(availability.clone()) {
            if let Some(Cover::Waiting(since)) = self.reveal.covers.get_mut(index) {
                if !self.animate || ready.is_none() || (since.is_none() && ready == Some(true)) {
                    self.reveal.covers[index] = Cover::Shown;
                    continue;
                }
                let expires = *since.get_or_insert(self.now) + ROW_TIMEOUT;
                deadline = Some(deadline.map_or(expires, |first: Instant| first.min(expires)));
                all_ready &= ready == Some(true);
            }
        }
        let Some(deadline) = deadline else {
            return;
        };
        if self.blocked {
            return;
        }
        let ready_at = if all_ready { self.now } else { deadline };
        let eligible = if self.animate && self.now < deadline {
            self.reveal
                .next_row_at
                .map_or(ready_at, |next| next.max(ready_at).min(deadline))
        } else {
            ready_at
        };
        if eligible > self.now {
            self.blocked = true;
            self.wake_at = Some(eligible);
            return;
        }

        let mut start = self.now;
        for (&index, ready) in indices.iter().zip(availability) {
            if let Some(cover @ Cover::Waiting(_)) = self.reveal.covers.get_mut(index) {
                *cover = if ready == Some(true) {
                    let fade = Cover::Fading(start);
                    start += STAGGER;
                    fade
                } else {
                    Cover::Released
                };
            }
        }
        if start > self.now {
            self.reveal.next_row_at = Some(self.now + STAGGER);
        }
    }

    pub fn tracks(&self, index: usize) -> bool {
        self.reveal.tracks(index)
    }

    pub fn opacity(&mut self, index: usize) -> f32 {
        let Some(cover) = self.reveal.covers.get_mut(index) else {
            return 1.;
        };
        let start = match *cover {
            Cover::Waiting(_) => return 0.,
            Cover::Released => {
                *cover = Cover::Fading(self.now);
                self.now
            }
            Cover::Fading(start) => start,
            Cover::Shown => return 1.,
        };
        let progress = self.now.saturating_duration_since(start).as_secs_f32() / FADE.as_secs_f32();
        if !self.animate || progress >= 1. {
            *cover = Cover::Shown;
            return 1.;
        }
        self.redraw = true;
        progress * progress * (3. - 2. * progress)
    }

    pub fn finish(self, window: &Window, cx: &mut App) {
        if self.redraw {
            window.request_animation_frame();
        }
        if self.reveal.wake.as_ref().map(|(at, _)| *at) == self.wake_at {
            return;
        }
        let view = window.current_view();
        self.reveal.wake = self.wake_at.map(|at| {
            let timer = cx
                .background_executor()
                .timer(at.saturating_duration_since(Instant::now()));
            let task = cx.spawn(async move |cx| {
                timer.await;
                cx.update(|cx| cx.notify(view));
            });
            (at, task)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ready_lower_row_waits_then_covers_fade_from_left_to_right() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(4);
        let mut cold = reveal.frame(start, true);
        cold.row(&[0, 1], [Some(false); 2].into_iter());
        cold.row(&[2, 3], [Some(false); 2].into_iter());
        let mut frame = reveal.frame(start + STAGGER, true);
        frame.row(&[0, 1], [Some(false), Some(true)].into_iter());
        frame.row(&[2, 3], [Some(true); 2].into_iter());
        assert_eq!(frame.opacity(2), 0.);

        let ready = start + Duration::from_millis(110);
        let mut frame = reveal.frame(ready, true);
        frame.row(&[0, 1], [Some(true); 2].into_iter());
        frame.row(&[2, 3], [Some(true); 2].into_iter());

        let mut frame = reveal.frame(ready + STAGGER, true);
        frame.row(&[0, 1], [Some(true); 2].into_iter());
        frame.row(&[2, 3], [Some(true); 2].into_iter());
        assert!(frame.opacity(0) > 0.);
        assert_eq!(frame.opacity(1), 0.);
        assert_eq!(frame.opacity(2), 0.);

        let mut frame = reveal.frame(ready + FADE / 2, true);
        let opacity = (0..4).map(|index| frame.opacity(index)).collect::<Vec<_>>();
        assert_eq!(opacity[0], 0.5);
        assert!(opacity.windows(2).all(|pair| pair[0] >= pair[1]));
        assert!(opacity[2] > opacity[3]);
    }

    #[test]
    fn timeout_releases_ready_covers_and_late_images_fade_independently() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(4);
        for now in [start, start + ROW_TIMEOUT] {
            let mut frame = reveal.frame(now, true);
            frame.row(&[0, 1], [Some(false), Some(true)].into_iter());
            frame.row(&[2, 3], [Some(true); 2].into_iter());
        }
        let late = start + ROW_TIMEOUT + FADE + STAGGER;
        let mut frame = reveal.frame(late, true);
        assert_eq!(frame.opacity(1), 1.);
        assert_eq!(frame.opacity(3), 1.);
        assert_eq!(frame.opacity(0), 0.);
        assert_eq!(reveal.frame(late + FADE / 2, true).opacity(0), 0.5);
    }

    #[test]
    fn a_row_schedules_its_timeout_and_staggers_ready_covers_across_missing_posters() {
        let start = Instant::now();
        let deadline = start + ROW_TIMEOUT;
        let mut reveal = CoverReveal::new(4);
        reveal
            .frame(start, true)
            .row(&[0, 1, 2, 3], [Some(false); 4].into_iter());
        let availability = [Some(true), None, Some(true), Some(false)];
        let mut frame = reveal.frame(start, true);
        frame.row(&[0, 1, 2, 3], availability.into_iter());
        assert_eq!(frame.wake_at, Some(deadline));
        assert_eq!(frame.opacity(0), 0.);
        assert_eq!(frame.opacity(2), 0.);

        let mut frame = reveal.frame(deadline, true);
        frame.row(&[0, 1, 2, 3], availability.into_iter());
        assert_eq!(frame.opacity(0), 0.);
        let mut frame = reveal.frame(deadline + STAGGER, true);
        assert!(frame.opacity(0) > 0.);
        assert_eq!(frame.opacity(2), 0.);
        let mut frame = reveal.frame(deadline + STAGGER + FADE / 2, true);
        assert!(frame.opacity(0) > frame.opacity(2));
        assert_eq!(frame.opacity(2), 0.5);
    }

    #[test]
    fn a_changed_rail_keeps_shown_posters_visible_and_reveals_new_ones() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(2);
        let mut frame = reveal.frame(start, false);
        frame.row(&[0, 1], [Some(true); 2].into_iter());
        assert_eq!(frame.opacity(0), 1.);
        assert_eq!(frame.opacity(1), 1.);

        reveal.retain_shown([Some(1), None, Some(0)]);
        reveal
            .frame(start, true)
            .row(&[0, 1, 2], [Some(true), Some(false), Some(true)].into_iter());
        let mut frame = reveal.frame(start, true);
        frame.row(&[0, 1, 2], [Some(true); 3].into_iter());
        assert_eq!(frame.opacity(0), 1.);
        assert_eq!(frame.opacity(1), 0.);
        assert_eq!(frame.opacity(2), 1.);
        assert_eq!(reveal.frame(start + FADE / 2, true).opacity(1), 0.5);
    }

    #[test]
    fn warm_covers_show_immediately_even_when_an_earlier_row_is_waiting() {
        let mut reveal = CoverReveal::new(4);
        let mut frame = reveal.frame(Instant::now(), true);
        frame.row(&[0, 1], [Some(false), Some(true)].into_iter());
        frame.row(&[2, 3], [Some(true); 2].into_iter());
        assert_eq!(frame.opacity(0), 0.);
        for index in 1..4 {
            assert_eq!(frame.opacity(index), 1.);
        }
        assert!(!frame.redraw);
    }

    #[test]
    fn reduced_motion_reveals_ready_covers_without_a_fade() {
        let mut reveal = CoverReveal::new(2);
        let mut frame = reveal.frame(Instant::now(), false);
        frame.row(&[0, 1], [Some(false), Some(true)].into_iter());
        assert!(frame.wake_at.is_none());
        assert_eq!(frame.opacity(1), 1.);
        assert!(!frame.redraw);
    }
}
