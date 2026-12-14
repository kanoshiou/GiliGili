use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::CoverSize;
use gpui_kit::{App, Div, Pixels, RenderImage, Size, Task, Window, base::animation::cubic_bezier};

use super::{
    CoverVariant, feed_cover,
    image_cache::{ImageCache, ImageKey},
    image_policy::Visibility,
};

const MAX_WAIT: Duration = Duration::from_millis(32);
const ROW_DELAY: Duration = Duration::from_millis(12);
const COLUMN_DELAY: Duration = Duration::from_millis(6);
const ENTRANCE: Duration = Duration::from_millis(120);
const QUICK_FADE: Duration = Duration::from_millis(80);
const INITIAL_SCALE: f32 = 0.985;
const INITIAL_TEXT: f32 = 0.45;

#[derive(Clone, Copy)]
pub struct CoverVisual {
    pub opacity: f32,
    pub scale: f32,
    pub text: f32,
}

impl CoverVisual {
    pub const SHOWN: Self = Self { opacity: 1., scale: 1., text: 1. };
    pub const EMPTY: Self = Self { opacity: 0., ..Self::SHOWN };

    fn fading(opacity: f32, zoom: bool) -> Self {
        Self {
            opacity,
            scale: if zoom {
                INITIAL_SCALE + (1. - INITIAL_SCALE) * opacity
            } else {
                1.
            },
            text: INITIAL_TEXT + (1. - INITIAL_TEXT) * opacity,
        }
    }
}

pub struct CoverTile {
    pub image: Div,
    pub visual: CoverVisual,
}

pub struct CoverViewport {
    pub positions: Range<usize>,
    pub columns: usize,
    pub offset: Pixels,
}

#[derive(Default)]
enum ViewportState {
    #[default]
    New,
    Entering(Pixels),
    Scrolled,
}

impl ViewportState {
    fn observe(&mut self, offset: Pixels) {
        match self {
            Self::New => *self = Self::Entering(offset),
            Self::Entering(origin) if *origin != offset => *self = Self::Scrolled,
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Motion {
    Wave { row: Instant, column: usize },
    Fade { start: Instant, from: f32, text_ready: bool },
}

impl Motion {
    fn sample(self, now: Instant) -> CoverVisual {
        let (start, duration, from) = match self {
            Self::Wave { row, column } => (row + COLUMN_DELAY * column as u32, ENTRANCE, 0.),
            Self::Fade { start, from, .. } => (start, QUICK_FADE, from),
        };
        let t = now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32();
        if t >= 1. {
            return CoverVisual::SHOWN;
        }
        let eased = cubic_bezier(0.22, 1., 0.36, 1.)(t);
        let mut visual =
            CoverVisual::fading(from + (1. - from) * eased, matches!(self, Self::Wave { .. }));
        if matches!(self, Self::Fade { text_ready: true, .. }) {
            visual.text = 1.;
        }
        visual
    }
}

#[derive(Clone, Copy)]
enum Cover {
    New,
    Loading(Instant),
    Buffered(Instant),
    Late,
    Playing(Motion),
    Shown,
}

#[derive(Clone, Copy)]
pub enum CoverStyle {
    Feed(Size<Pixels>),
    Sized { size: CoverSize, radius: Pixels },
}

impl CoverStyle {
    fn load(self, url: &str, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
        match self {
            Self::Feed(size) => feed_cover::load_feed_cover(url, size, Visibility::Visible, window, cx),
            Self::Sized { size, .. } => super::load_sized_cover(url, size, window, cx),
        }
    }

    pub(super) fn preload(self, url: &str, distance: Pixels, window: &Window, cx: &mut App) {
        match self {
            Self::Feed(size) => {
                feed_cover::load_feed_cover(url, size, Visibility::Nearby(distance), window, cx);
            }
            Self::Sized { size, .. } => {
                let key = ImageKey::Cover(CoverVariant::Sized(size).source(url));
                ImageCache::nearby(key, distance, size.rgba_bytes(), window, cx);
            }
        }
    }

    pub fn fallback(self, url: Option<&String>) -> Div {
        match self {
            Self::Feed(_) => feed_cover::feed_cover(url.map(String::as_str)),
            Self::Sized { size, radius } => super::sized_cover_with_radius(url, size, radius),
        }
    }
}

struct PreparedCover {
    index: usize,
    image: Option<Arc<RenderImage>>,
    visual: CoverVisual,
}

pub struct CoverBatch {
    style: CoverStyle,
    first: usize,
    covers: Vec<PreparedCover>,
}

impl CoverBatch {
    pub fn render(&self, position: usize, url: Option<&String>, cx: &App) -> CoverTile {
        let Some(cover) = position.checked_sub(self.first).and_then(|i| self.covers.get(i)) else {
            return CoverTile {
                image: self.style.fallback(url),
                visual: CoverVisual::SHOWN,
            };
        };
        let radius = match self.style {
            CoverStyle::Feed(_) => super::COVER_RADIUS,
            CoverStyle::Sized { radius, .. } => radius,
        };
        let visual = cover.visual;
        let image = super::present_cover(cover.image.clone(), visual, radius, cx);
        CoverTile { image, visual }
    }
}

#[derive(Default)]
pub struct CoverReveal {
    covers: Vec<Cover>,
    viewport: ViewportState,
    wake: Option<(Instant, Task<()>)>,
}

impl CoverReveal {
    pub fn new(count: usize) -> Self {
        Self { covers: vec![Cover::New; count], ..Self::default() }
    }

    pub fn resize(&mut self, count: usize) {
        self.covers.resize(count, Cover::New);
    }

    pub fn retain_shown(&mut self, previous: impl IntoIterator<Item = Option<usize>>) {
        self.covers = previous
            .into_iter()
            .map(|index| match index.and_then(|index| self.covers.get(index)) {
                Some(Cover::Shown) => Cover::Shown,
                _ => Cover::New,
            })
            .collect();
        self.viewport = ViewportState::New;
        self.wake = None;
    }

    pub fn trim(&mut self, removed: usize) {
        self.covers.drain(..removed.min(self.covers.len()));
    }

    pub fn mark_shown(&mut self, index: usize) {
        if let Some(cover) = self.covers.get_mut(index) {
            *cover = Cover::Shown;
        }
    }

    pub fn tracks(&self, index: usize) -> bool {
        self.covers
            .get(index)
            .is_some_and(|cover| !matches!(cover, Cover::Shown))
    }

    pub fn prepare<'a>(
        &mut self,
        viewport: CoverViewport,
        style: CoverStyle,
        item: impl Fn(usize) -> (usize, Option<&'a String>),
        window: &mut Window,
        cx: &mut App,
    ) -> CoverBatch {
        let CoverViewport { positions: visible, columns, offset } = viewport;
        let first = visible.start;
        self.viewport.observe(offset);
        let mut frame = self.frame(Instant::now(), !cx.reduce_motion());
        let mut covers: Vec<_> = visible
            .map(|position| {
                let (index, url) = item(position);
                let image = match url {
                    Some(url) => {
                        let image = style.load(url, window, cx);
                        frame.stage(index, image.is_some());
                        image
                    }
                    None => {
                        frame.reveal.mark_shown(index);
                        None
                    }
                };
                PreparedCover { index, image, visual: CoverVisual::EMPTY }
            })
            .collect();
        for row in covers.chunks(columns.max(1)) {
            if !frame.row(row.iter().map(|cover| cover.index)) {
                break;
            }
        }
        for cover in &mut covers {
            cover.visual = frame.visual(cover.index);
            if cover.image.is_none() {
                cover.visual.opacity = 0.;
            }
        }
        frame.finish(window, cx);
        CoverBatch { style, first, covers }
    }

    fn frame(&mut self, now: Instant, animate: bool) -> RevealFrame<'_> {
        RevealFrame {
            scrolling: matches!(self.viewport, ViewportState::Scrolled),
            reveal: self,
            now,
            animate,
            warm: true,
            deadline: None,
            next_row: None,
            redraw: false,
            wake_at: None,
        }
    }
}

struct RevealFrame<'a> {
    reveal: &'a mut CoverReveal,
    now: Instant,
    animate: bool,
    scrolling: bool,
    warm: bool,
    deadline: Option<Instant>,
    next_row: Option<Instant>,
    redraw: bool,
    wake_at: Option<Instant>,
}

impl RevealFrame<'_> {
    fn stage(&mut self, index: usize, ready: bool) {
        let Some(cover) = self.reveal.covers.get_mut(index) else {
            return;
        };
        if !self.animate {
            *cover = Cover::Shown;
            return;
        }
        if !ready {
            if !matches!(cover, Cover::Late | Cover::Loading(_)) {
                *cover = Cover::Loading(self.now);
            }
            self.warm = false;
            return;
        }
        match *cover {
            Cover::Shown | Cover::Playing(Motion::Fade { .. }) => return,
            Cover::Playing(motion) => {
                if self.scrolling {
                    let from = motion.sample(self.now).opacity;
                    *cover = Cover::Playing(Motion::Fade { start: self.now, from, text_ready: false });
                }
                return;
            }
            Cover::New if self.scrolling => {
                *cover = Cover::Shown;
                return;
            }
            previous if self.scrolling || matches!(previous, Cover::Late) => {
                *cover = Cover::Playing(Motion::Fade {
                    start: self.now,
                    from: 0.,
                    text_ready: matches!(previous, Cover::Late),
                });
                return;
            }
            _ => {}
        }
        self.warm &= matches!(cover, Cover::New);
        let since = match *cover {
            Cover::Buffered(since) => since,
            _ => self.now,
        };
        *cover = Cover::Buffered(since);
        let deadline = since + MAX_WAIT;
        self.deadline = Some(self.deadline.map_or(deadline, |at| at.min(deadline)));
    }

    fn row(&mut self, indices: impl Iterator<Item = usize> + Clone) -> bool {
        if self.scrolling || !self.animate {
            return true;
        }
        let start = self.next_row.unwrap_or(self.now).max(self.now);
        let mut missing = false;
        for index in indices.clone() {
            match self.reveal.covers.get(index) {
                Some(Cover::Loading(_)) => missing = true,
                Some(Cover::Playing(Motion::Wave { row, .. })) => {
                    self.next_row =
                        Some(self.next_row.map_or(*row + ROW_DELAY, |at| at.max(*row + ROW_DELAY)));
                }
                _ => {}
            }
        }
        if missing && self.deadline.is_none_or(|deadline| self.now < deadline) {
            self.wake_at = self.deadline;
            return false;
        }
        for (column, index) in indices.enumerate() {
            let Some(cover) = self.reveal.covers.get_mut(index) else {
                continue;
            };
            match *cover {
                Cover::Loading(_) => *cover = Cover::Late,
                Cover::Buffered(_) if self.warm && start == self.now => *cover = Cover::Shown,
                Cover::Buffered(_) => {
                    *cover = Cover::Playing(Motion::Wave { row: start, column });
                    self.next_row = Some(start + ROW_DELAY);
                }
                _ => {}
            }
        }
        true
    }

    fn visual(&mut self, index: usize) -> CoverVisual {
        let Some(cover) = self.reveal.covers.get_mut(index) else {
            return CoverVisual::SHOWN;
        };
        match *cover {
            Cover::New | Cover::Buffered(_) => CoverVisual::fading(0., false),
            Cover::Loading(since) => {
                let at = since + MAX_WAIT + ENTRANCE;
                if self.now >= at {
                    *cover = Cover::Late;
                    return CoverVisual::EMPTY;
                }
                self.wake_at = Some(self.wake_at.map_or(at, |next| at.min(next)));
                CoverVisual::fading(0., false)
            }
            Cover::Late => CoverVisual::EMPTY,
            Cover::Shown => CoverVisual::SHOWN,
            Cover::Playing(motion) => {
                let visual = motion.sample(self.now);
                if visual.opacity >= 1. {
                    *cover = Cover::Shown;
                } else {
                    self.redraw = true;
                }
                visual
            }
        }
    }

    fn finish(self, window: &Window, cx: &mut App) {
        if self.redraw {
            window.request_animation_frame();
        }
        let Some(at) = self.wake_at else {
            self.reveal.wake = None;
            return;
        };
        if self
            .reveal
            .wake
            .as_ref()
            .is_some_and(|(next, _)| *next > self.now && *next <= at)
        {
            return;
        }
        let view = window.current_view();
        let timer = cx
            .background_executor()
            .timer(at.saturating_duration_since(Instant::now()));
        let task = cx.spawn(async move |cx| {
            timer.await;
            cx.update(|cx| cx.notify(view));
        });
        self.reveal.wake = Some((at, task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::px;

    impl RevealFrame<'_> {
        fn grid(&mut self, indices: &[usize], columns: usize, ready: impl Fn(usize) -> bool) {
            for &index in indices {
                self.stage(index, ready(index));
            }
            for row in indices.chunks(columns) {
                if !self.row(row.iter().copied()) {
                    break;
                }
            }
        }
    }

    #[test]
    fn six_columns_follow_the_diagonal_after_out_of_order_decoding() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(18);
        let indices = (0..18).collect::<Vec<_>>();
        let mut frame = reveal.frame(start, true);
        frame.grid(&indices, 6, |index| index != 1);
        assert!(indices.iter().all(|&i| frame.visual(i).opacity == 0.));
        assert_eq!(frame.wake_at, Some(start + MAX_WAIT));
        assert!(!frame.redraw);

        let ready = start + MAX_WAIT / 2;
        for elapsed in 0..=400 {
            let elapsed = Duration::from_millis(elapsed);
            let mut frame = reveal.frame(ready + elapsed, true);
            frame.grid(&indices, 6, |_| true);
            for &index in &indices {
                let delay = ROW_DELAY * (index / 6) as u32 + COLUMN_DELAY * (index % 6) as u32;
                let visual = frame.visual(index);
                assert_eq!(visual.opacity > 0., elapsed > delay);
                if elapsed >= delay + ENTRANCE {
                    assert_eq!(visual.opacity, 1.);
                    assert_eq!(visual.scale, 1.);
                }
            }
        }
    }

    #[test]
    fn wave_decelerates_without_overshoot_and_brightens_the_caption() {
        let row = Instant::now();
        let motion = Motion::Wave { row, column: 0 };
        let mut last = motion.sample(row);
        assert_eq!(last.scale, INITIAL_SCALE);
        assert_eq!(last.text, INITIAL_TEXT);
        assert_eq!(last.opacity, 0.);
        assert!(motion.sample(row + ENTRANCE / 2).opacity > 0.8);
        for t in 1..=240 {
            let v = motion.sample(row + Duration::from_millis(t));
            assert!((last.opacity..=1.).contains(&v.opacity));
            assert!((last.scale..=1.).contains(&v.scale));
            assert!((last.text..=1.).contains(&v.text));
            last = v;
        }
        assert_eq!(last.text, 1.);
    }

    #[test]
    fn a_row_uses_its_predecessors_start_even_when_it_finishes_on_a_later_frame() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(12);
        let indices = [1, 3, 4, 6, 7, 9, 10, 11];
        let mut frame = reveal.frame(start, true);
        frame.grid(&indices, 3, |i| i != 7);
        assert_eq!(frame.visual(1).opacity, 0.);
        assert!(frame.redraw);
        let mut frame = reveal.frame(start + COLUMN_DELAY, true);
        frame.grid(&indices, 3, |_| true);
        assert!(frame.visual(1).opacity > 0.);
        assert_eq!(frame.visual(6).opacity, 0.);
        let mut frame = reveal.frame(start + ROW_DELAY + Duration::from_millis(1), true);
        frame.grid(&indices, 3, |_| true);
        assert!(frame.visual(6).opacity > 0.);
        assert_eq!(frame.visual(7).opacity, 0.);
        assert_eq!(frame.visual(10).opacity, 0.);
    }

    #[test]
    fn slow_images_release_the_gate_and_fade_in_without_dimming_the_caption_again() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(4);
        let indices = [0, 1, 2, 3];
        let mut frame = reveal.frame(start, true);
        frame.grid(&indices, 2, |i| i != 0);
        assert_eq!(frame.wake_at, Some(start + MAX_WAIT));
        assert_eq!(frame.visual(1).opacity, 0.);
        let mut frame = reveal.frame(start + MAX_WAIT, true);
        frame.grid(&indices, 2, |i| i != 0);
        assert_eq!(frame.visual(0).text, 1.);
        assert_eq!(frame.visual(1).opacity, 0.);
        assert!(frame.redraw);
        let mut frame = reveal.frame(start + MAX_WAIT + ROW_DELAY, true);
        frame.grid(&indices, 2, |_| true);
        assert_eq!(frame.visual(0).text, 1.);
        assert_eq!(frame.visual(0).scale, 1.);
        assert!(frame.visual(1).opacity > 0.);
    }

    #[test]
    fn scrolling_cancels_pending_delays_and_uses_only_a_quick_fade() {
        let now = Instant::now();
        let mut reveal = CoverReveal::new(6);
        let indices = [0, 1, 2, 3, 4, 5];
        reveal.viewport.observe(px(0.));
        reveal.frame(now, true).grid(&indices, 3, |i| i != 0);
        reveal.viewport.observe(px(-9.));
        let mut frame = reveal.frame(now, true);
        frame.grid(&indices, 3, |i| i != 0);
        assert!(frame.wake_at.is_none());
        for i in 1..6 {
            assert_eq!(frame.visual(i).scale, 1.);
            assert_eq!(frame.visual(i).opacity, 0.);
        }
        let mut frame = reveal.frame(now + QUICK_FADE, true);
        frame.grid(&indices, 3, |i| i != 0);
        assert!((1..6).all(|i| frame.visual(i).opacity == 1.));
        assert!(!frame.redraw);
        reveal.retain_shown([None, None]);
        reveal.viewport.observe(px(0.));
        assert!(!reveal.frame(now, true).scrolling);
    }

    #[test]
    fn prefetched_rows_show_immediately_while_late_images_fade_in() {
        let now = Instant::now();
        let mut reveal = CoverReveal::new(4);
        reveal.viewport.observe(px(0.));
        reveal.viewport.observe(px(-240.));
        let mut frame = reveal.frame(now, true);
        frame.grid(&[2, 3], 2, |i| i == 2);
        assert_eq!(frame.visual(2).opacity, 1.);
        assert_eq!(frame.visual(3).opacity, 0.);
        assert!(!frame.redraw);
        let mut frame = reveal.frame(now + MAX_WAIT, true);
        frame.grid(&[2, 3], 2, |_| true);
        assert_eq!(frame.visual(2).opacity, 1.);
        assert_eq!(frame.visual(3).opacity, 0.);
        assert!(frame.redraw);
        assert_eq!(reveal.frame(now + MAX_WAIT + QUICK_FADE, true).visual(3).opacity, 1.);
    }

    #[test]
    fn scrolling_mid_wave_keeps_current_opacity_and_drops_the_zoom() {
        let now = Instant::now();
        let mut reveal = CoverReveal::new(2);
        reveal.viewport.observe(px(0.));
        reveal.frame(now, true).grid(&[0, 1], 2, |_| false);
        reveal.frame(now, true).grid(&[0, 1], 2, |_| true);
        let moving = now + COLUMN_DELAY;
        let before = reveal.frame(moving, true).visual(0);
        assert!(before.opacity > 0.);
        reveal.viewport.observe(px(-30.));
        let mut frame = reveal.frame(moving, true);
        frame.grid(&[0, 1], 2, |_| true);
        assert_eq!(frame.visual(0).opacity, before.opacity);
        assert_eq!(frame.visual(0).scale, 1.);
        assert_eq!(frame.visual(1).scale, 1.);
    }

    #[test]
    fn warm_and_retained_posters_stay_visible_and_reduced_motion_never_waits() {
        let start = Instant::now();
        let mut reveal = CoverReveal::new(2);
        let mut frame = reveal.frame(start, true);
        frame.grid(&[0, 1], 2, |_| true);
        assert_eq!(frame.visual(0).opacity, 1.);
        assert_eq!(frame.visual(1).opacity, 1.);
        reveal.retain_shown([Some(1), None, Some(0), None]);
        reveal.mark_shown(3);
        let mut frame = reveal.frame(start, true);
        frame.stage(1, false);
        assert!(!frame.row(0..4));
        assert_eq!(frame.visual(0).opacity, 1.);
        assert_eq!(frame.visual(2).opacity, 1.);
        let mut frame = reveal.frame(start, false);
        frame.grid(&[0, 1, 2, 3], 2, |i| i != 3);
        assert_eq!(frame.visual(1).opacity, 1.);
        assert!(!frame.redraw);
        assert!(frame.wake_at.is_none());
    }
}
