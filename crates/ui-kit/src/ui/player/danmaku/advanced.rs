use std::{fmt::Write as _, num::NonZeroU32};

use app_core::danmaku::Advanced;
use gpui::{Radians, Size, TransformationMatrix};
use gpui_kit::{App, Asset, Bounds, Font, Hsla, Pixels, Point, Window, point, px, rgb, size};

use super::{
    Cue, Text, TextPart,
    color::{Edge, MAX_RASTER_SIDE, MAX_RASTER_PIXELS, STANDARD_OUTLINE, escape},
    shape,
};
use crate::ui::theme::InterfaceFonts;

fn advanced_font(requested: Option<&str>, installed: &[String], fallback: &Font) -> Font {
    let family = requested.and_then(|name| {
        let alternatives: &[&str] = match name.to_ascii_lowercase().as_str() {
            "simsun" | "nsimsun" | "宋体" => &["SimSun", "宋体", "Songti SC", "Noto Serif CJK SC"],
            "fangsong" | "仿宋" => &["FangSong", "仿宋", "STFangsong"],
            "simhei" | "黑体" => &["SimHei", "黑体", "PingFang SC", "Noto Sans CJK SC"],
            "microsoft yahei" | "microsoft yahei ui" | "微软雅黑" => &[
                "Microsoft YaHei",
                "Microsoft YaHei UI",
                "微软雅黑",
                "PingFang SC",
                "Noto Sans CJK SC",
            ],
            "kaiti" | "楷体" => &["KaiTi", "楷体", "Kaiti SC", "STKaiti"],
            _ => &[],
        };
        std::iter::once(name)
            .chain(alternatives.iter().copied())
            .find_map(|candidate| installed.iter().find(|s| s.eq_ignore_ascii_case(candidate)))
    });
    Font {
        family: family.map_or_else(|| fallback.family.clone(), |name| name.clone().into()),
        ..fallback.clone()
    }
}

pub(super) struct SvgFonts;

impl Asset for SvgFonts {
    type Source = ();
    type Output = ();

    fn load(_: (), cx: &mut App) -> impl Future<Output = ()> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let _ = renderer.parse_svg(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><text font-family="sans-serif" font-weight="600" y="24">弹</text></svg>"#.as_bytes());
        }
    }
}

pub(super) enum AdvancedText {
    Plain(Text),
    Vector(VectorText),
}

impl AdvancedText {
    pub(super) fn extent(&self) -> [f32; 2] {
        match self {
            Self::Plain(text) => [text.width.into(), text.height.into()],
            Self::Vector(text) => text.extent,
        }
    }

    pub(super) fn new(
        cue: &Cue,
        motion: &Advanced,
        fallback: &Font,
        translucent: bool,
        window: &Window,
        cx: &App,
    ) -> Self {
        let installed = cx
            .try_global::<InterfaceFonts>()
            .map_or(&[][..], InterfaceFonts::installed_families);
        let font = advanced_font(motion.family.as_deref(), installed, fallback);
        let font_size = cue.font_size.map_or(36, NonZeroU32::get).min(256) as f32;
        let outline = if motion.outline { STANDARD_OUTLINE } else { 0. };
        let edge = Edge::new(font_size, outline, cue.color, cue.colorful);
        let line_height = px(font_size);
        let color = rgb(cue.color).into();
        let mut width = px(0.);
        let mut height = px(0.);
        let mut parts = Vec::new();
        for text in motion.text.lines() {
            let line = shape(text.to_owned(), font_size, &font, window);
            let baseline = (line_height + line.ascent - line.descent) / 2. + height;
            width = width.max(line.width);
            height += line_height;
            parts.push(TextPart {
                edge,
                gradient_width: cue.colorful.then_some(line.width),
                line,
                offset: point(px(0.), baseline),
                color,
                artwork: None,
                emote: None,
            });
        }
        let mut text = Text {
            jump: None,
            counter: None,
            parts,
            width,
            height,
            padding_x: px(0.),
            outline,
            own: false,
        };
        let transformed = motion.rotation != 0. || motion.horizontal_scale != 1.;
        let opaque = motion.alpha == (1., 1.);
        if !text.parts.is_empty()
            && (transformed
                || (!opaque && motion.outline && !text.parts.iter().any(TextPart::has_emoji)))
        {
            Self::Vector(VectorText::new(
                &text,
                motion,
                &font,
                translucent || !opaque,
                window.scale_factor(),
            ))
        } else {
            if opaque && (motion.outline || cue.colorful) {
                text.prepare_color(cue, &font, motion.text.lines());
            }
            Self::Plain(text)
        }
    }

    pub(super) fn warm(&mut self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Plain(text) => text.warm_color(window, cx),
            Self::Vector(text) => {
                let tile = text.tile;
                let transform = TransformationMatrix::unit();
                let clear = gpui_kit::transparent_black();
                text.fill.paint(tile, transform, clear, window, cx);
                if let Some(outline) = &text.outline {
                    outline.paint(tile, transform, clear, window, cx);
                }
            }
        }
    }

    pub(super) fn bounds(&self, origin: Point<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Plain(text) => text.bounds(origin),
            Self::Vector(text) => Bounds::new(origin + text.bounds.origin, text.bounds.size),
        }
    }

    pub(super) fn paint(
        &self,
        origin: Point<Pixels>,
        opacity: f32,
        window: &mut Window,
        cx: &gpui_kit::App,
    ) {
        match self {
            Self::Plain(text) => text.paint(origin, opacity, false, window),
            Self::Vector(text) => text.paint(origin, opacity, window, cx),
        }
    }
}

pub(super) struct VectorText {
    extent: [f32; 2],
    bounds: Bounds<Pixels>,
    transform: TransformationMatrix,
    tile: Bounds<Pixels>,
    color: Hsla,
    edge: Edge,
    fill: SvgMask,
    outline: Option<SvgMask>,
}

impl VectorText {
    fn new(text: &Text, motion: &Advanced, font: &Font, translucent: bool, scale: f32) -> Self {
        let part = &text.parts[0];
        let edge = part.edge;
        let color = part.color;
        let font_size = f32::from(part.line.font_size);
        let extent = [f32::from(text.width), f32::from(text.height)];
        let padding = (font_size * 0.2).ceil();
        let width = (extent[0] + padding * 2.).ceil();
        let height = (extent[1] + padding * 2.).ceil();
        let canvas = size(px(width), px(height));
        let (tile, stretch) = raster_size(canvas, scale);
        let raster_width = (f32::from(tile.size.width) * scale).round();
        let raster_height = (f32::from(tile.size.height) * scale).round();
        let transform = TransformationMatrix::unit()
            .rotate(Radians(motion.rotation.to_radians()))
            .scale(size(motion.horizontal_scale, 1.));
        let offset = transform.apply(point(px(-padding), px(-padding)));
        let transform = TransformationMatrix {
            translation: [offset.x.into(), offset.y.into()],
            ..transform
        };
        let bounds = transformed_bounds(canvas, transform).dilate(px(edge.padding()));
        let mut lines = String::new();
        for (line, part) in motion.text.lines().zip(&text.parts) {
            let baseline = f32::from(part.offset.y) + padding;
            let length = part.line.width;
            let label = escape(&line.replace(char::is_control, " "));
            let _ = write!(
                lines,
                r#"<text x="{padding}" y="{baseline}" textLength="{length}" lengthAdjust="spacingAndGlyphs">{label}</text>"#
            );
        }
        let family = escape(&font.family);
        let weight = font.weight.0;
        let mask = |body: &str| {
            SvgMask::new(format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{raster_width}" height="{raster_height}" viewBox="0 0 {width} {height}" preserveAspectRatio="none"><defs><g id="label" font-family="{family}, sans-serif" font-size="{font_size}" font-weight="{weight}" xml:space="preserve">{lines}</g></defs>{body}</svg>"##
            ))
        };
        let fill = mask(r##"<use xlink:href="#label"/>"##);
        let outline = (translucent && edge.width > 0.).then(|| {
            let thickness = edge.width * 2.;
            mask(&format!(r##"<mask id="edge"><rect width="{width}" height="{height}" fill="white"/><use xlink:href="#label" fill="black"/></mask><use xlink:href="#label" mask="url(#edge)" fill="none" stroke="white" stroke-width="{thickness}" stroke-linejoin="round"/>"##))
        });
        let transform = transform.scale(stretch);
        Self {
            extent,
            bounds,
            transform,
            tile,
            color,
            edge,
            fill,
            outline,
        }
    }

    fn paint(&self, origin: Point<Pixels>, opacity: f32, window: &mut Window, cx: &App) {
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        if opacity <= 0. || !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        let scale = window.scale_factor();
        let tile = self.tile;
        let [x, y] = self.transform.translation;
        let transform = TransformationMatrix {
            translation: [(f32::from(origin.x) + x) * scale, (f32::from(origin.y) + y) * scale],
            ..self.transform
        };
        let edge = self.edge;
        if edge.width > 0. {
            let shadow: Hsla = rgb(if edge.halo { 0xffffff } else { 0 }).into();
            if let Some(outline) = &self.outline {
                outline.paint(tile, transform, shadow.opacity(opacity * edge.stroke_alpha), window, cx);
            } else {
                for (dx, dy) in [(-1., 0.), (1., 0.), (0., -1.), (0., 1.)] {
                    let mut at = transform;
                    at.translation[0] += dx * edge.width * scale;
                    at.translation[1] += dy * edge.width * scale;
                    self.fill.paint(
                        tile,
                        at,
                        shadow.opacity(edge.stroke_alpha * opacity * 0.65),
                        window,
                        cx,
                    );
                    let mut at = transform;
                    at.translation[0] += dx * edge.blur * scale;
                    at.translation[1] += (dy * edge.blur + if edge.halo { 0. } else { 1. }) * scale;
                    self.fill.paint(
                        tile,
                        at,
                        shadow.opacity(opacity * if edge.halo { 0.12 } else { 0.2 }),
                        window,
                        cx,
                    );
                }
            }
        }
        self.fill
            .paint(tile, transform, self.color.opacity(opacity), window, cx);
    }
}

fn transformed_bounds(canvas: Size<Pixels>, transform: TransformationMatrix) -> Bounds<Pixels> {
    let rect = Bounds::new(Point::default(), canvas);
    let start = transform.apply(rect.origin);
    let mut min = start;
    let mut max = start;
    for corner in [rect.top_right(), rect.bottom_left(), rect.bottom_right()] {
        let at = transform.apply(corner);
        min = min.min(&at);
        max = max.max(&at);
    }
    Bounds::from_corners(min, max)
}

fn raster_size(canvas: Size<Pixels>, scale: f32) -> (Bounds<Pixels>, Size<f32>) {
    let width = f32::from(canvas.width) * scale;
    let height = f32::from(canvas.height) * scale;
    let ratio = (MAX_RASTER_SIDE / width.max(height))
        .min((MAX_RASTER_PIXELS / (width * height)).sqrt())
        .min(1.);
    let factor = gpui::SMOOTH_SVG_SCALE_FACTOR;
    let w = (width * ratio / factor).floor().max(1.);
    let h = (height * ratio / factor).floor().max(1.);
    let tile = Bounds::new(Point::default(), size(px(w / scale), px(h / scale)));
    (tile, size(width / w, height / h))
}

struct SvgMask {
    key: gpui_kit::SharedString,
    data: String,
}

impl SvgMask {
    fn new(data: String) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        data.hash(&mut hash);
        let key = format!("advanced-danmaku-{:016x}", hash.finish()).into();
        Self { key, data }
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        transform: TransformationMatrix,
        color: Hsla,
        window: &mut Window,
        cx: &gpui_kit::App,
    ) {
        let _ =
            window.paint_svg(bounds, self.key.clone(), Some(self.data.as_bytes()), transform, color, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_motion() -> Advanced {
        use app_core::danmaku::{Coordinate, Layer, Trajectory};
        Advanced {
            layer: Layer { segment: 1, order: 0 },
            text: "哈".repeat(25),
            family: None,
            trajectory: Trajectory::Line {
                from: [Coordinate::Relative(0.5); 2],
                to: [Coordinate::Relative(0.5); 2],
            },
            alpha: (1., 1.),
            duration: 6.,
            travel: 0.,
            delay: 0.,
            ease_in: false,
            outline: true,
            rotation: 225.,
            horizontal_scale: 1.,
        }
    }

    #[test]
    fn rotation_tint_and_fade_share_the_untransformed_fill() {
        let mut app = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        app.add_empty_window().update(|window, cx| {
            let build = |motion: &Advanced, color| {
                let cue = Cue {
                    occurrences: Default::default(),
                    position: 96.,
                    mode: app_core::danmaku::Mode::Advanced,
                    font_size: NonZeroU32::new(44),
                    color,
                    colorful: false,
                    parts: Default::default(),
                    advanced: Some(std::sync::Arc::new(motion.clone())),
                    own: false,
                };
                match AdvancedText::new(&cue, motion, &Font::default(), false, window, cx) {
                    AdvancedText::Vector(text) => Some(text),
                    AdvancedText::Plain(_) => None,
                }
            };
            let mut motion = sample_motion();
            let first = build(&motion, 0xffffff).unwrap();
            motion.rotation = 270.;
            motion.horizontal_scale = -0.5;
            motion.alpha = (1., 0.);
            let second = build(&motion, 0x222222).unwrap();
            assert_eq!(first.fill.key, second.fill.key);
            assert_eq!(first.tile, second.tile);
            assert_ne!(first.bounds, second.bounds);
            assert!(first.outline.is_none());
            assert!(second.outline.is_some());
            assert!(!first.fill.data.contains("feGaussianBlur"));
            assert!(!second.outline.unwrap().data.contains("feGaussianBlur"));
        });
    }

    #[test]
    fn rotated_and_mirrored_bounds_follow_the_text_origin() {
        let transform = TransformationMatrix::unit()
            .rotate(Radians(std::f32::consts::FRAC_PI_2))
            .scale(size(-0.5, 1.));
        let bounds = transformed_bounds(size(px(200.), px(30.)), transform);
        assert!((f32::from(bounds.left()) + 30.).abs() < 0.001);
        assert!(f32::from(bounds.right()).abs() < 0.001);
        assert!((f32::from(bounds.top()) + 100.).abs() < 0.001);
        assert!(f32::from(bounds.bottom()).abs() < 0.001);
    }

    #[test]
    fn raster_budget_includes_supersampling_and_preserves_display_size() {
        for scale in [1., 1.25, 2., 3.] {
            for (w, h) in [(1520., 80.), (50000., 20.), (256., 50000.), (8000., 8000.)] {
                let (tile, stretch) = raster_size(size(px(w), px(h)), scale);
                let width = (f32::from(tile.size.width) * scale).round();
                let height = (f32::from(tile.size.height) * scale).round();
                let factor = gpui::SMOOTH_SVG_SCALE_FACTOR;
                assert!(width.max(height) * factor <= MAX_RASTER_SIDE);
                assert!(width * height * factor * factor <= MAX_RASTER_PIXELS);
                assert!((width * stretch.width / scale - w).abs() < 0.01);
                assert!((height * stretch.height / scale - h).abs() < 0.01);
            }
        }
    }

    #[test]
    fn resolves_advanced_families_before_falling_back_to_the_interface_font() {
        let fallback = Font::default();
        let installed = ["Songti SC", "SimHei", "PingFang SC", "Kaiti SC"].map(str::to_owned);
        let resolve = |name| advanced_font(Some(name), &installed, &fallback);
        assert_eq!(resolve("simhei").family.as_ref(), "SimHei");
        assert_eq!(resolve("SimSun").family.as_ref(), "Songti SC");
        assert_eq!(resolve("Microsoft YaHei").family.as_ref(), "PingFang SC");
        assert_eq!(resolve("kaiti").family.as_ref(), "Kaiti SC");
        assert_eq!(resolve("missing").family, fallback.family);
        assert_eq!(resolve("missing").weight, fallback.weight);
    }
}
