use gpui_kit::{Bounds, Pixels, Window, px};

const MIB: usize = 1024 * 1024;
pub(super) const MAX_LOADS: usize = 16;
pub(super) const MAX_LOADS_WHILE_WARMING: usize = MAX_LOADS / 2;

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Visibility {
    Visible,
    Nearby(Pixels),
    Distant,
}

impl Visibility {
    pub(super) fn preload_distance(extent: Pixels) -> Pixels {
        extent / 2.
    }

    pub fn for_window(bounds: Bounds<Pixels>, window: &Window) -> Self {
        let clip = window.content_mask().bounds;
        if !clip.is_empty() {
            return Self::classify(bounds, clip);
        }
        let viewport = Bounds::new(Default::default(), window.viewport_size());
        match Self::classify(bounds, viewport) {
            Self::Visible => Self::Nearby(px(0.)),
            other => other,
        }
    }

    fn classify(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> Self {
        if bounds.is_empty() || viewport.is_empty() {
            return Self::Distant;
        }
        if bounds.intersects(&viewport) {
            return Self::Visible;
        }
        let dx = (bounds.left() - viewport.right())
            .max(viewport.left() - bounds.right())
            .max(px(0.));
        let dy = (bounds.top() - viewport.bottom())
            .max(viewport.top() - bounds.bottom())
            .max(px(0.));
        if dx > Self::preload_distance(viewport.size.width)
            || dy > Self::preload_distance(viewport.size.height)
        {
            Self::Distant
        } else {
            Self::Nearby(dx + dy)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    #[test]
    fn preload_only_the_nearby_band_on_each_axis() {
        let tile = |x, y| Bounds::new(point(px(x), px(y)), size(px(100.), px(100.)));
        let viewport = tile(0., 0.);
        assert_eq!(Visibility::classify(tile(0., 99.), viewport), Visibility::Visible);
        assert_eq!(Visibility::classify(tile(0., -125.), viewport), Visibility::Nearby(px(25.)));
        assert_eq!(Visibility::classify(tile(105., 0.), viewport), Visibility::Nearby(px(5.)));
        assert_eq!(Visibility::classify(tile(0., 151.), viewport), Visibility::Distant);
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
