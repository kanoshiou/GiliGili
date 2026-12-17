use gpui_kit::{Bounds, Pixels, Point, Size, point, px, size};

const READING_WIDTH: Pixels = px(840.);
const HORIZONTAL_INSET: Pixels = px(72.);
const TOP: Pixels = px(50.);
const BOTTOM: Pixels = px(78.);
const MAX_AUTO_SCALE: f32 = 2.;

#[derive(Default)]
pub(super) struct Camera {
    pub(super) scale: Option<f32>,
    fullscreen: bool,
    offset: Point<Pixels>,
    drag: Option<Point<Pixels>>,
}

impl Camera {
    pub(super) fn new(fullscreen: bool) -> Self {
        Self { fullscreen, ..Self::default() }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::new(self.fullscreen);
    }

    pub(super) fn top(&self) -> Pixels {
        if self.fullscreen { px(0.) } else { TOP }
    }

    pub(super) fn reading_height(&self, viewport: Size<Pixels>) -> Pixels {
        if self.fullscreen {
            viewport.height
        } else {
            (viewport.height - TOP - BOTTOM).max(px(1.))
        }
    }

    pub(super) fn scale(&self, image: Size<Pixels>, viewport: Size<Pixels>) -> f32 {
        self.scale.unwrap_or_else(|| {
            let width = if self.fullscreen {
                viewport.width
            } else {
                (viewport.width - HORIZONTAL_INSET).max(px(1.))
            };
            let scale = if tall(image) {
                width.min(READING_WIDTH) / image.width
            } else {
                (width / image.width).min(self.reading_height(viewport) / image.height)
            };
            scale.min(MAX_AUTO_SCALE)
        })
    }

    pub(super) fn begin_drag(
        &mut self,
        native: Size<Pixels>,
        viewport: Size<Pixels>,
        position: Point<Pixels>,
    ) -> bool {
        if !self.frame(native, viewport).contains(&position) {
            return false;
        }
        self.drag = Some(position);
        true
    }

    pub(super) fn drag_to(
        &mut self,
        native: Size<Pixels>,
        viewport: Size<Pixels>,
        position: Point<Pixels>,
    ) -> bool {
        let Some(previous) = self.drag else {
            return false;
        };
        self.pan(native, viewport, position - previous);
        self.drag = Some(position);
        true
    }

    pub(super) fn end_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn frame(&self, native: Size<Pixels>, viewport: Size<Pixels>) -> Bounds<Pixels> {
        let scale = self.scale(native, viewport);
        let image = native.map(|axis| axis * scale);
        let mut origin = self.base_origin(native, viewport, image) + self.offset;
        let top = self.top();
        let bottom = top + self.reading_height(viewport);
        if tall(native) && image.height > bottom - top {
            origin.y = origin.y.clamp(bottom - image.height, top);
        } else {
            origin.y = origin.y.clamp(px(40.) - image.height, viewport.height - px(62.));
        }
        origin.x = origin.x.clamp(px(36.) - image.width, viewport.width - px(36.));
        Bounds::new(origin, image)
    }

    fn base_origin(
        &self,
        native: Size<Pixels>,
        viewport: Size<Pixels>,
        image: Size<Pixels>,
    ) -> Point<Pixels> {
        point(
            (viewport.width - image.width) / 2.,
            if self.scale.is_none() && tall(native) {
                self.top()
            } else {
                (viewport.height - image.height) / 2.
            },
        )
    }

    pub(super) fn pan(&mut self, native: Size<Pixels>, viewport: Size<Pixels>, delta: Point<Pixels>) {
        let frame = self.frame(native, viewport);
        self.offset = frame.origin - self.base_origin(native, viewport, frame.size) + delta;
    }

    pub(super) fn zoom(
        &mut self,
        native: Size<Pixels>,
        viewport: Size<Pixels>,
        anchor: Point<Pixels>,
        scale: f32,
    ) {
        let frame = self.frame(native, viewport);
        let ratio = scale / (frame.size.width / native.width);
        let origin = anchor - (anchor - frame.origin).map(|axis| axis * ratio);
        self.scale = Some(scale);
        self.offset = origin
            - point(
                (viewport.width - native.width * scale) / 2.,
                (viewport.height - native.height * scale) / 2.,
            );
    }
}

pub(super) fn tall(image: Size<Pixels>) -> bool {
    image.height > image.width * 2.5
}

pub(super) fn window_size(
    image: Size<Pixels>,
    screen: Size<Pixels>,
    minimum: Size<Pixels>,
) -> Size<Pixels> {
    let limit = screen.map(|axis| axis * 0.8);
    let scale = Camera::default().scale(image, limit);
    size(
        (image.width * scale + HORIZONTAL_INSET)
            .min(limit.width)
            .max(minimum.width),
        (image.height * scale + TOP + BOTTOM)
            .min(limit.height)
            .max(minimum.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_uses_the_entire_viewport_even_after_reset() {
        let viewport = size(px(1280.), px(800.));
        let mut camera = Camera::new(true);
        let native = size(px(2560.), px(1600.));
        camera.zoom(native, viewport, point(px(300.), px(200.)), 1.);
        camera.reset();
        assert_eq!(camera.frame(native, viewport), Bounds::new(point(px(0.), px(0.)), viewport));
        let long = size(px(800.), px(4000.));
        assert_eq!(camera.frame(long, viewport).origin.y, px(0.));
        camera.pan(long, viewport, point(px(0.), px(-5000.)));
        assert_eq!(camera.frame(long, viewport).bottom(), viewport.height);
    }

    #[test]
    fn pop_out_follows_image_shape_and_limits_long_images_to_reading_width() {
        let screen = size(px(1920.), px(1080.));
        let minimum = size(px(410.), px(280.));
        assert_eq!(window_size(size(px(64.), px(64.)), screen, minimum), minimum);
        let landscape = window_size(size(px(3000.), px(1000.)), screen, minimum);
        assert_eq!(landscape.width, px(1536.));
        assert_eq!(landscape.height, px(616.));
        let portrait = window_size(size(px(500.), px(1000.)), screen, minimum);
        assert_eq!(portrait, size(px(440.), px(864.)));
        let long = window_size(size(px(500.), px(4000.)), screen, minimum);
        assert_eq!(long, size(px(912.), px(864.)));
    }

    #[test]
    fn small_images_enlarge_within_the_viewport_and_stop_at_double_size() {
        let viewport = size(px(1000.), px(720.));
        assert_eq!(Camera::default().scale(size(px(100.), px(80.)), viewport), 2.);
        assert_eq!(Camera::default().scale(size(px(600.), px(400.)), viewport), 592. / 400.);
        assert_eq!(Camera::default().scale(size(px(400.), px(900.)), viewport), 592. / 900.);
    }

    #[test]
    fn narrow_windows_use_the_available_width_for_long_images() {
        let viewport = size(px(432.), px(600.));
        let native = size(px(720.), px(2400.));
        assert_eq!(Camera::default().scale(native, viewport), 0.5);
    }

    #[test]
    fn drag_moves_an_image_at_its_initial_scale() {
        let viewport = size(px(800.), px(600.));
        let native = size(px(1000.), px(500.));
        let mut camera = Camera::default();
        let initial = camera.frame(native, viewport);
        let start = point(px(400.), px(300.));
        let delta = point(px(80.), px(40.));

        camera.begin_drag(native, viewport, start);
        camera.drag_to(native, viewport, start + delta);
        camera.end_drag();
        camera.drag_to(native, viewport, start);

        let moved = camera.frame(native, viewport);
        assert_eq!(moved.origin, initial.origin + delta);
        assert_eq!(moved.size, initial.size);
    }

    #[test]
    fn drag_does_not_move_an_image_when_started_on_the_background() {
        let viewport = size(px(800.), px(600.));
        let native = size(px(1000.), px(500.));
        let mut camera = Camera::default();
        let initial = camera.frame(native, viewport);

        camera.begin_drag(native, viewport, point(px(20.), px(60.)));
        camera.drag_to(native, viewport, point(px(400.), px(300.)));

        assert_eq!(camera.frame(native, viewport), initial);
    }

    #[test]
    fn fit_starts_at_the_top_and_pan_reaches_the_end_of_a_long_image() {
        let viewport = size(px(1000.), px(720.));
        let native = size(px(1080.), px(5000.));
        let mut camera = Camera::default();
        let initial = camera.frame(native, viewport);
        assert_eq!(initial.size.width, px(840.));
        assert_eq!(initial.origin.y, px(50.));
        camera.pan(native, viewport, point(px(0.), px(-5000.)));
        assert_eq!(camera.frame(native, viewport).bottom(), px(642.));
        camera.pan(native, viewport, point(px(0.), px(10.)));
        assert_eq!(camera.frame(native, viewport).bottom(), px(652.));
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor_in_place() {
        let viewport = size(px(960.), px(720.));
        let native = size(px(888.), px(592.));
        let mut camera = Camera::default();
        let anchor = point(px(310.), px(240.));
        let before = camera.frame(native, viewport);
        camera.zoom(native, viewport, anchor, 2.);
        let after = camera.frame(native, viewport);
        assert_eq!(anchor - after.origin, (anchor - before.origin).map(|axis| axis * 2.));
    }
}
