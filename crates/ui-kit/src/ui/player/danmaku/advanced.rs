use std::{cell::RefCell, fmt::Write as _, num::NonZeroU32};

use app_core::danmaku::Advanced;
use gpui::{Radians, Size, TransformationMatrix};
use gpui_kit::{App, Bounds, Font, Pixels, Point, Window, point, px, rgb, size};

use super::{
    Cue, Text, TextPart,
    color::{Artwork, Edge, STANDARD_OUTLINE, VIP, escape},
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

pub(super) enum AdvancedText {
    Plain(Text),
    Vector(Box<VectorText>),
}

impl AdvancedText {
    pub(super) fn extent(&self) -> [f32; 2] {
        match self {
            Self::Plain(text) => [text.width.into(), text.height.into()],
            Self::Vector(text) => [text.fallback.width.into(), text.fallback.height.into()],
        }
    }

    pub(super) fn new(
        cue: &Cue,
        motion: &Advanced,
        fallback: &Font,
        window: &Window,
        cx: &mut App,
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
                emote: None,
            });
        }
        let text = Text {
            #[cfg(target_os = "macos")]
            bitmap: Default::default(),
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
            let mut artwork = vector_artwork(&text, motion, &font, cue.color);
            if artwork.start(window, cx) {
                return Self::Vector(Box::new(VectorText {
                    fallback: text,
                    artwork,
                    fade: Default::default(),
                }));
            }
        }
        Self::Plain(text)
    }

    pub(super) fn bounds(&self, origin: Point<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Plain(text) => text.bounds(origin),
            Self::Vector(text) if text.artwork.failed() => text.fallback.bounds(origin),
            Self::Vector(text) => {
                Bounds::new(origin + text.artwork.bounds.origin, text.artwork.bounds.size)
            }
        }
    }

    pub(super) fn paint(&self, origin: Point<Pixels>, opacity: f32, window: &mut Window, cx: &mut App) {
        match self {
            Self::Plain(text) => text.paint(origin, opacity, false, window),
            Self::Vector(text) if text.artwork.failed() => {
                text.fallback.paint(origin, opacity, false, window)
            }
            Self::Vector(text) => text.paint(origin, opacity, window, cx),
        }
    }
}

pub(super) struct VectorText {
    fallback: Text,
    artwork: Artwork,
    fade: RefCell<gpui::Interactivity>,
}

fn vector_artwork(text: &Text, motion: &Advanced, font: &Font, color: u32) -> Artwork {
    let part = &text.parts[0];
    let edge = part.edge;
    let font_size = f32::from(part.line.font_size);
    let extent = [f32::from(text.width), f32::from(text.height)];
    let padding = (font_size * 0.2).ceil();
    let width = (extent[0] + padding * 2.).ceil();
    let height = (extent[1] + padding * 2.).ceil();
    let canvas = size(px(width), px(height));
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
    let [[a, c], [b, d]] = transform.rotation_scale;
    let [x, y] = transform.translation;
    let x = x - f32::from(bounds.left());
    let y = y - f32::from(bounds.top());
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let effects = edge.svg(Bounds::new(Point::default(), bounds.size));
    let (gradient, fill) = if part.gradient_width.is_some() {
        let [pink, violet, blue] = VIP;
        (
            format!(
                r##"<linearGradient id="vip"><stop stop-color="#{pink:06x}"/><stop offset=".5" stop-color="#{violet:06x}"/><stop offset="1" stop-color="#{blue:06x}"/></linearGradient>"##
            ),
            "url(#vip)".to_owned(),
        )
    } else {
        (String::new(), format!("#{color:06x}"))
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{width}" height="{height}"><defs>{gradient}<g id="label" transform="matrix({a} {b} {c} {d} {x} {y})" font-family="{family}, sans-serif" font-size="{font_size}" font-weight="{weight}" xml:space="preserve">{lines}</g></defs>{effects}<use xlink:href="#label" fill="{fill}"/></svg>"##
    );
    Artwork::new(svg, bounds, &font.family)
}

impl VectorText {
    fn paint(&self, origin: Point<Pixels>, opacity: f32, window: &mut Window, cx: &mut App) {
        let bounds = self.artwork.bounds + origin;
        if opacity <= 0. || !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        if opacity >= 1. {
            self.artwork.paint(origin, window);
        } else {
            let mut fade = self.fade.borrow_mut();
            fade.base_style.opacity = Some(opacity);
            fade.paint(None, None, bounds, None, window, cx, |_, window, _| {
                self.artwork.paint(origin, window);
            });
        }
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
    fn transformed_text_preserves_tint_and_mirrored_bounds() {
        let mut app = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        app.add_empty_window().update(|window, _| {
            let mut motion = sample_motion();
            let font = Font { family: "Helvetica".into(), ..Font::default() };
            let mut text = Text {
                #[cfg(target_os = "macos")]
                bitmap: Default::default(),
                jump: None,
                counter: None,
                width: px(500.),
                height: px(44.),
                padding_x: px(0.),
                outline: STANDARD_OUTLINE,
                own: false,
                parts: vec![TextPart {
                    edge: Edge::new(44., STANDARD_OUTLINE, 0xffffff, false),
                    gradient_width: None,
                    line: shape(motion.text.clone(), 44., &font, window),
                    offset: point(px(0.), px(35.)),
                    color: rgb(0xffffff).into(),
                    emote: None,
                }],
            };
            let first = vector_artwork(&text, &motion, &font, 0xffffff);
            motion.rotation = 270.;
            motion.horizontal_scale = -0.5;
            motion.alpha = (1., 0.);
            let second = vector_artwork(&text, &motion, &font, 0x222222);
            assert_ne!(first.bounds, second.bounds);
            assert!(second.source.contains("#222222"));
            assert!(second.source.contains("matrix("));
            motion.text = "MWMWMW".into();
            text.parts[0].gradient_width = Some(text.width);
            let gradient = vector_artwork(&text, &motion, &font, 0xffffff);
            assert!(gradient.source.contains("url(#vip)"));
            #[cfg(target_os = "macos")]
            {
                let image =
                    super::super::color::rasterize(&gradient.source, "Helvetica", 128, 640).unwrap();
                let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
                assert!(pixels.iter().any(|p| p[3] > 245 && p[0] > p[2]));
                assert!(pixels.iter().any(|p| p[3] > 245 && p[0] < p[2]));
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fading_vip_uses_native_glyphs_after_async_raster_failure() {
        use gpui::{Context, IntoElement, Render, Styled, canvas};
        use std::{rc::Rc, cell::Cell};

        struct Effect {
            text: Rc<RefCell<Option<AdvancedText>>>,
            painted: Rc<Cell<bool>>,
        }
        impl Render for Effect {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let text = self.text.clone();
                let painted = self.painted.clone();
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let mut state = text.borrow_mut();
                        let origin = bounds.center();
                        let text = state.get_or_insert_with(|| {
                            let cue = super::super::tests::fading_vip();
                            let motion = cue.advanced.as_ref().unwrap();
                            let font = Font { family: "Helvetica".into(), ..Default::default() };
                            let mut text = AdvancedText::new(&cue, motion, &font, window, cx);
                            let AdvancedText::Vector(vector) = &mut text else {
                                panic!("missing vector")
                            };
                            assert!(vector.fallback.parts[0].gradient_width.is_some());
                            vector.artwork =
                                Artwork::new("<svg".into(), vector.artwork.bounds, "Helvetica");
                            assert!(vector.artwork.start(window, cx));
                            assert_ne!(vector.artwork.bounds + origin, vector.fallback.bounds(origin));
                            text
                        });
                        let AdvancedText::Vector(vector) = text else {
                            unreachable!()
                        };
                        if vector.artwork.failed() {
                            let expected = vector.fallback.bounds(origin);
                            assert_eq!(text.bounds(origin), expected);
                            let mut sprites = Vec::new();
                            window.with_sprite_bounds(&mut sprites, |window| {
                                text.paint(origin, 0.5, window, cx)
                            });
                            painted.set(sprites.iter().any(|sprite| sprite.intersects(&expected)));
                        }
                    },
                )
                .size_full()
            }
        }
        let mut app = super::super::tests::apple_app();
        let painted = Rc::new(Cell::new(false));
        let (_, cx) =
            app.add_window_view(|_, _| Effect { text: Default::default(), painted: painted.clone() });
        cx.run_until_parked();
        assert!(painted.get());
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
