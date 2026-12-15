use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    time::Instant,
};

use gpui_kit::{App, AppContext, Bounds, Entity, Pixels, Point, Window};

use super::image_cache::ImageCache;

const MIB: usize = 1024 * 1024;
pub(super) const MAX_LOADS: usize = 16;
pub(super) const MAX_LOADS_WHILE_WARMING: usize = MAX_LOADS / 2;
const MAX_UPLOADS: usize = 8;
pub(super) const FAST_UPLOADS: usize = MAX_UPLOADS / 2;

pub(super) struct Budget {
    pub feed: usize,
    pub inactive: usize,
}

impl Budget {
    pub fn new(bytes: usize, elevated: bool) -> Self {
        if elevated {
            return Self { feed: 0, inactive: 0 };
        }
        Self {
            feed: bytes.saturating_mul(2).clamp(16 * MIB, 48 * MIB),
            inactive: bytes.clamp(6 * MIB, 24 * MIB),
        }
    }

    pub fn viewport_bytes(window: &Window) -> usize {
        let size = window.viewport_size();
        let scale = window.scale_factor();
        let edge = |edge: Pixels| (f32::from(edge) * scale).ceil() as usize;
        edge(size.width).saturating_mul(edge(size.height)).saturating_mul(4)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Motion {
    pub horizontal: bool,
    pub speed: f32,
}

impl Motion {
    pub fn fast(self) -> bool {
        self.speed.abs() >= 11.
    }

    pub fn prefetch_slots(self) -> usize {
        if self.speed == 0. || self.fast() {
            MAX_LOADS_WHILE_WARMING
        } else {
            MAX_LOADS - 2
        }
    }

    pub fn band(self, forward: bool) -> f32 {
        if self.speed == 0. {
            0.5
        } else if forward == self.speed.is_sign_positive() {
            (0.5 + self.speed.abs() * 0.12).min(2.)
        } else if self.fast() {
            0.
        } else {
            0.12
        }
    }

    fn priority(self, gap: f32, forward: bool) -> Option<f32> {
        let band = self.band(forward);
        if band == 0. || gap > band {
            return None;
        }
        let behind = self.speed != 0. && forward != self.speed.is_sign_positive();
        let lead = if self.fast() {
            (self.speed.abs() * 0.07 - 0.5).clamp(0., 1.75)
        } else {
            0.
        };
        Some(if behind { 3. + gap } else { (gap - lead).abs() })
    }
}

struct Sample {
    origin: Point<Pixels>,
    time: Instant,
    motion: Motion,
}

impl Sample {
    fn update(&mut self, origin: Point<Pixels>, viewport: Bounds<Pixels>, now: Instant) {
        let delta = self.origin - origin;
        let seconds = now
            .saturating_duration_since(self.time)
            .as_secs_f32()
            .clamp(0.008, 0.08);
        self.origin = origin;
        self.time = now;
        let horizontal = delta.x.abs() > delta.y.abs();
        let (distance, extent) = if horizontal {
            (delta.x, viewport.size.width)
        } else {
            (delta.y, viewport.size.height)
        };
        if distance == Pixels::ZERO || extent <= Pixels::ZERO {
            self.motion = Motion::default();
            return;
        }
        let mut speed = distance / extent / seconds;
        if self.motion.horizontal == horizontal && speed * self.motion.speed > 0. {
            speed = self.motion.speed * 0.35 + speed * 0.65;
        }
        self.motion = Motion { horizontal, speed };
    }
}

pub(super) fn grid_motion(
    first: usize,
    bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    window: &mut Window,
) -> Motion {
    let now = window.frame_time();
    let origin = bounds.origin - viewport.origin;
    window.with_global_id(("grid-motion", first).into(), |id, window| {
        window.with_element_state(id, |state: Option<Sample>, window| {
            let Some(mut sample) = state else {
                let motion = Motion::default();
                return (motion, Sample { origin, time: now, motion });
            };
            if sample.time == now {
                return (sample.motion, sample);
            }
            sample.update(origin, viewport, now);
            if sample.motion.speed != 0. {
                window.request_animation_frame();
            }
            (sample.motion, sample)
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Visibility {
    Visible,
    Nearby(f32),
    Distant,
}

impl Visibility {
    pub fn for_window(bounds: Bounds<Pixels>, window: &Window, cx: &App) -> Self {
        let clip = window.content_mask().bounds;
        let motion = ImageCache::motion(window, cx);
        if !clip.is_empty() {
            return Self::classify(bounds, clip, motion);
        }
        let viewport = Bounds::new(Default::default(), window.viewport_size());
        match Self::classify(bounds, viewport, motion) {
            Self::Visible => Self::Nearby(0.),
            other => other,
        }
    }

    fn classify(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>, motion: Motion) -> Self {
        if bounds.is_empty() || viewport.is_empty() {
            return Self::Distant;
        }
        if bounds.intersects(&viewport) {
            return Self::Visible;
        }
        let axis = |horizontal, before: Pixels, after: Pixels, extent: Pixels| {
            if before < Pixels::ZERO && after < Pixels::ZERO {
                return Some(0.);
            }
            let motion = if motion.horizontal == horizontal {
                motion
            } else {
                Motion::default()
            };
            motion.priority(before.max(after) / extent, after >= Pixels::ZERO)
        };
        let dx = axis(
            true,
            viewport.left() - bounds.right(),
            bounds.left() - viewport.right(),
            viewport.size.width,
        );
        let dy = axis(
            false,
            viewport.top() - bounds.bottom(),
            bounds.top() - viewport.bottom(),
            viewport.size.height,
        );
        match (dx, dy) {
            (Some(x), Some(y)) => Self::Nearby(x + y),
            _ => Self::Distant,
        }
    }
}

#[derive(Default)]
pub(super) struct Uploads {
    frame: Option<Instant>,
    resident: HashMap<gpui::ImageId, Entity<()>>,
    count: usize,
    pub redraws: HashSet<gpui_kit::EntityId>,
}

impl Uploads {
    pub fn admit(&mut self, id: gpui::ImageId, frame: Instant, busy: bool, cx: &mut App) -> bool {
        if self.frame != Some(frame) {
            self.frame = Some(frame);
            self.resident
                .retain(|_, marker| cx.is_read_without_view(marker.entity_id()));
            self.count = 0;
            self.redraws.clear();
        }
        let marker = match self.resident.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                if self.count >= if busy { FAST_UPLOADS } else { MAX_UPLOADS } {
                    return false;
                }
                self.count += 1;
                entry.insert(cx.new(|_| ()))
            }
        };
        marker.read(cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, TestDispatcher, point, px, size};

    #[test]
    fn preload_only_the_nearby_band_on_each_axis() {
        let tile = |x, y| Bounds::new(point(px(x), px(y)), size(px(100.), px(100.)));
        let viewport = tile(0., 0.);
        assert_eq!(
            Visibility::classify(tile(0., 99.), viewport, Motion::default()),
            Visibility::Visible
        );
        assert_eq!(
            Visibility::classify(tile(0., -125.), viewport, Motion::default()),
            Visibility::Nearby(0.25)
        );
        assert_eq!(
            Visibility::classify(tile(105., 0.), viewport, Motion::default()),
            Visibility::Nearby(0.05)
        );
        assert_eq!(
            Visibility::classify(tile(0., 151.), viewport, Motion::default()),
            Visibility::Distant
        );
    }

    #[test]
    fn acceleration_reversal_and_stopping_change_the_prefetch_band() {
        let origin = point(px(0.), px(0.));
        let viewport = Bounds::new(origin, size(px(800.), px(500.)));
        let start = Instant::now();
        let mut sample = Sample { origin, time: start, motion: Motion::default() };
        let step = std::time::Duration::from_millis(20);
        sample.update(point(px(0.), px(-20.)), viewport, start + step);
        let slow = sample.motion;
        assert!(slow.band(true) > slow.band(false));
        assert!(slow.priority(0.5, true) < slow.priority(0., false));
        sample.update(point(px(0.), px(-260.)), viewport, start + step * 2);
        let fast = sample.motion;
        assert!(fast.fast() && fast.band(true) > slow.band(true));
        assert_eq!(fast.priority(0., false), None);
        assert!(fast.priority(0.5, true) < fast.priority(0., true));
        sample.update(origin, viewport, start + step * 3);
        assert_eq!(sample.motion.priority(0., true), None);
        assert!(sample.motion.priority(0.5, false).is_some());
        sample.update(origin, viewport, start + step * 4);
        assert!(!sample.motion.fast());
        assert_eq!(sample.motion.band(true), sample.motion.band(false));
        sample.update(point(px(320.), px(0.)), viewport, start + step * 5);
        assert!(sample.motion.horizontal);
        let left = Bounds::new(point(px(-900.), px(0.)), size(px(100.), px(100.)));
        let right = Bounds::new(point(px(800.), px(0.)), left.size);
        assert!(matches!(
            Visibility::classify(left, viewport, sample.motion),
            Visibility::Nearby(_)
        ));
        assert_eq!(Visibility::classify(right, viewport, sample.motion), Visibility::Distant);
    }

    #[test]
    fn uploads_are_spread_across_frames_without_charging_duplicate_images() {
        let app = TestAppContext::build(TestDispatcher::new(0), None);
        let mut uploads = Uploads::default();
        let start = Instant::now();
        app.update(|cx| {
            for (frame, busy, limit) in [
                (start, true, FAST_UPLOADS),
                (start + std::time::Duration::from_millis(16), false, MAX_UPLOADS),
            ] {
                for i in 0..limit {
                    assert!(uploads.admit(gpui::ImageId(i), frame, busy, cx));
                }
                assert!(!uploads.admit(gpui::ImageId(limit), frame, busy, cx));
                assert!(uploads.admit(gpui::ImageId(0), frame, busy, cx));
            }
        });
    }

    #[test]
    fn cached_sidebar_images_stay_visible_when_new_avatars_use_the_upload_budget() {
        use gpui_kit::{Context, RenderImage, StyleRefinement, canvas, div, prelude::*};
        use std::sync::Arc;

        fn image() -> Arc<RenderImage> {
            crate::ui::render_cover(image::DynamicImage::new_rgba8(1, 1))
        }

        fn picture(image: Arc<RenderImage>) -> impl IntoElement {
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    ImageCache::paint(bounds, bounds, px(0.), image, window, cx);
                },
            )
            .size(px(24.))
        }

        struct Sidebar(Vec<Arc<RenderImage>>);
        impl Render for Sidebar {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(self.0.iter().cloned().map(picture))
            }
        }

        struct Page(Entity<Sidebar>);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .child(picture(image()))
                    .child(self.0.clone().cached(StyleRefinement::default().w(px(24.)).h_full()))
            }
        }

        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let (_, cx) = app.add_window_view(|_, cx| {
            let covers = (0..MAX_UPLOADS).map(|_| image()).collect();
            Page(cx.new(|_| Sidebar(covers)))
        });
        cx.run_until_parked();
        let draw = |cx: &mut gpui_kit::VisualTestContext, refresh| {
            cx.update(|window, cx| {
                if refresh {
                    window.refresh();
                }
                window.draw(cx).clear(cx);
                window.rendered_scene().polychrome_sprites.len()
            })
        };
        for _ in 0..MAX_UPLOADS.div_ceil(FAST_UPLOADS - 1) {
            draw(cx, true);
        }
        assert_eq!(draw(cx, false), MAX_UPLOADS + 1);
        assert_eq!(draw(cx, false), MAX_UPLOADS + 1);
        assert_eq!(draw(cx, true), MAX_UPLOADS + 1);
    }

    #[test]
    fn budgets_follow_physical_pixels_with_caps_and_no_speculation_under_pressure() {
        let small = Budget::new(MIB, false);
        let retina = Budget::new(16 * MIB, false);
        let large = Budget::new(usize::MAX, false);
        assert!(small.feed < retina.feed && small.inactive < retina.inactive);
        assert_eq!((large.feed, large.inactive), (48 * MIB, 24 * MIB));
        let pressure = Budget::new(16 * MIB, true);
        assert_eq!((pressure.feed, pressure.inactive), (0, 0));
    }
}
