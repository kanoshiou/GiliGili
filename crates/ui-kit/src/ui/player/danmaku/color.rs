use std::sync::Arc;

use gpui_kit::{App, Asset, Bounds, Font, Pixels, RenderImage, Window, px};

use super::{Cue, Text};
use crate::ui::image_cache::{ImageCache, ImageKey, PageImage};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ColoredLine {
    svg: Arc<str>,
    scale: u32,
}

impl Asset for ColoredLine {
    type Source = Self;
    type Output = Option<Arc<RenderImage>>;

    fn load(source: Self, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let image = renderer
                .render_single_frame(source.svg.as_bytes(), f32::from_bits(source.scale))
                .ok()?;
            image
                .as_bytes(0)?
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] != 0)
                .then_some(image)
        }
    }
}

impl PageImage for ColoredLine {
    fn key(source: &Self) -> ImageKey {
        ImageKey::Danmaku(source.clone())
    }

    fn image(output: &Self::Output) -> Option<&Arc<RenderImage>> {
        output.as_ref()
    }
}

pub(super) struct Artwork {
    source: ColoredLine,
    bounds: Bounds<Pixels>,
    image: Option<Arc<RenderImage>>,
}

pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(super) const MAX_RASTER_SIDE: f32 = 4096.;
pub(super) const MAX_RASTER_PIXELS: f32 = 1_048_576.;
pub(super) const VIP: [u32; 3] = [0xff65ae, 0xca9df5, 0x459fe9];
pub(super) const STANDARD_OUTLINE: f32 = ui_core::preferences::danmaku::Style::STANDARD_OUTLINE;

#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub(super) width: f32,
    pub(super) blur: f32,
    pub(super) halo: bool,
    pub(super) stroke_alpha: f32,
}

impl Edge {
    pub(super) fn new(size: f32, outline: f32, color: u32, gradient: bool) -> Self {
        let [_, r, g, b] = color.to_be_bytes();
        let brightness = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
        let halo = !gradient && brightness < 50_000;
        let (width, blur, stroke_alpha) = if halo {
            ((size * 0.025).clamp(0.6, 0.8), (size * 0.052).clamp(1.5, 2.), 0.55)
        } else {
            let alpha = if !gradient && brightness >= 235_000 {
                0.82
            } else {
                0.65
            };
            ((size * 0.04).clamp(0.75, 1.5), (size * 0.08).clamp(1.5, 3.), alpha)
        };
        let width = width * (outline / STANDARD_OUTLINE);
        Self { width, blur, halo, stroke_alpha }
    }

    pub(super) fn padding(self) -> f32 {
        if self.width == 0. {
            0.
        } else {
            self.width + self.blur * 1.5 + 1.
        }
    }

    pub(super) fn svg(self, bounds: Bounds<Pixels>) -> String {
        if self.width == 0. {
            return String::new();
        }
        let x = bounds.left();
        let y = bounds.top();
        let width = bounds.size.width;
        let height = bounds.size.height;
        let sigma = self.blur * 0.5;
        let (ink, dy, alpha) = if self.halo {
            ("white", 0, 0.45)
        } else {
            ("black", 1, 0.7)
        };
        let thickness = self.width * 2.;
        let spread = if self.halo { thickness } else { self.width };
        let stroke_alpha = self.stroke_alpha;
        format!(
            r##"<filter id="soft" filterUnits="userSpaceOnUse" x="{x}" y="{y}" width="{width}" height="{height}"><feGaussianBlur stdDeviation="{sigma}"/></filter>
            <g filter="url(#soft)" opacity="{alpha}"><use xlink:href="#label" y="{dy}" fill="{ink}" stroke="{ink}" stroke-width="{spread}" stroke-linejoin="round"/></g>
            <use xlink:href="#label" fill="none" stroke="{ink}" stroke-width="{thickness}" stroke-linejoin="round" opacity="{stroke_alpha}"/>"##
        )
    }
}

impl Text {
    pub(super) fn warm_color(&mut self, window: &Window, cx: &mut App) {
        for part in &mut self.parts {
            if let Some(artwork) = &mut part.artwork
                && let Some(source) = artwork.source(window)
            {
                ImageCache::warm::<ColoredLine>(source, cx);
            }
        }
    }

    pub(super) fn update_color(&mut self, window: &mut Window, cx: &mut App) {
        for part in &mut self.parts {
            if let Some(artwork) = &mut part.artwork {
                artwork.update(window, cx);
            }
        }
    }

    pub(super) fn prepare_color<'a>(
        &mut self,
        cue: &Cue,
        font: &Font,
        labels: impl Iterator<Item = &'a str>,
    ) {
        for (part, label) in self.parts.iter_mut().zip(labels) {
            if label.trim().is_empty() {
                continue;
            }
            let line = &part.line;
            if line.width <= px(0.) || part.has_emoji() {
                continue;
            }
            let size = f32::from(line.font_size);
            let padding = px((size * 0.2 + part.edge.padding()).ceil());
            let bounds = Bounds::new(
                gpui_kit::point(-padding, -line.ascent - padding),
                gpui_kit::size(
                    (line.width + padding * 2.).ceil(),
                    (line.ascent + line.descent + padding * 2.).ceil(),
                ),
            );
            let width = bounds.size.width;
            let height = bounds.size.height;
            let x = padding;
            let y = -bounds.top();
            let start = padding - part.offset.x;
            let end = start + part.gradient_width.unwrap_or(line.width);
            let [pink, violet, blue] = VIP;
            let fill = if cue.colorful {
                "url(#vip)".to_owned()
            } else {
                format!("#{:06x}", cue.color)
            };
            let weight = font.weight.0;
            let family = escape(&font.family);
            let text = escape(&label.replace(char::is_control, " "));
            let length = line.width;
            let edge = part.edge.svg(Bounds::new(Default::default(), bounds.size));
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{width}" height="{height}">
                <defs><linearGradient id="vip" gradientUnits="userSpaceOnUse" x1="{start}" x2="{end}" y1="0" y2="0">
                <stop stop-color="#{pink:06x}"/><stop offset=".5" stop-color="#{violet:06x}"/><stop offset="1" stop-color="#{blue:06x}"/>
                </linearGradient>
                <text id="label" x="{x}" y="{y}" font-family="{family}, sans-serif" font-size="{size}" font-weight="{weight}" xml:space="preserve" textLength="{length}" lengthAdjust="spacingAndGlyphs">{text}</text></defs>
                {edge}<use xlink:href="#label" fill="{fill}"/></svg>"##
            );
            part.artwork = Some(Box::new(Artwork {
                source: ColoredLine { svg: svg.into(), scale: 0 },
                bounds,
                image: None,
            }));
        }
    }
}

impl Artwork {
    fn source(&mut self, window: &Window) -> Option<&ColoredLine> {
        let scale = window.scale_factor();
        let raster_scale = scale * gpui::SMOOTH_SVG_SCALE_FACTOR;
        let width = f32::from(self.bounds.size.width) * raster_scale;
        let height = f32::from(self.bounds.size.height) * raster_scale;
        self.source.scale = scale.to_bits();
        (width.max(height) <= MAX_RASTER_SIDE && width * height <= MAX_RASTER_PIXELS)
            .then_some(&self.source)
    }

    fn update(&mut self, window: &mut Window, cx: &mut App) {
        self.image = self
            .source(window)
            .and_then(|source| ImageCache::use_image::<ColoredLine>(source, window, cx).flatten());
    }

    pub(super) fn paint(&self, origin: gpui_kit::Point<Pixels>, window: &mut Window) -> bool {
        let Some(image) = &self.image else { return false };
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        !bounds.intersects(&window.content_mask().bounds)
            || window
                .paint_image(bounds, bounds, Default::default(), image.clone(), 0, false)
                .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::player::danmaku::{TextPart, vip_color};
    use gpui_kit::{LineLayout, point, rgb};

    #[test]
    fn outlines_contrast_with_saturated_primaries() {
        assert!(!Edge::new(21., STANDARD_OUTLINE, 0, true).halo);
        for color in [0, 0x142279, 0x0000ff] {
            assert!(Edge::new(21., STANDARD_OUTLINE, color, false).halo);
        }
        for color in [0xffffff, 0xff0000, 0x00ff00, 0xffff00] {
            assert!(!Edge::new(21., STANDARD_OUTLINE, color, false).halo);
        }
    }

    #[test]
    fn edges_scale_with_size_and_respect_disabled_outlines() {
        let small = Edge::new(16., STANDARD_OUTLINE, 0xffffff, false);
        let normal = Edge::new(21., STANDARD_OUTLINE, 0xffffff, false);
        let large = Edge::new(60., STANDARD_OUTLINE, 0xffffff, false);
        assert_eq!((small.width, small.blur), (0.75, 1.5));
        assert_eq!((normal.width, normal.blur), (0.84, 1.68));
        assert_eq!((large.width, large.blur), (1.5, 3.));
        assert_eq!(
            Edge::new(21., STANDARD_OUTLINE * 2., 0xffffff, false).width,
            normal.width * 2.
        );
        let blue = Edge::new(21., STANDARD_OUTLINE, 0x142279, false);
        let rotated = Edge::new(36., STANDARD_OUTLINE, 0x182974, false);
        assert_eq!((blue.width, blue.blur, blue.stroke_alpha), (0.6, 1.5, 0.55));
        assert_eq!(rotated.width, 0.8);
        assert!((rotated.blur - 1.872).abs() < 0.001);
        assert_eq!(normal.stroke_alpha, 0.82);
        assert_eq!(Edge::new(21., STANDARD_OUTLINE, 0xffffff, true).stroke_alpha, 0.65);
        for color in [0, 0xffffff] {
            let off = Edge::new(21., 0., color, false);
            assert_eq!(off.padding(), 0.);
            assert!(off.svg(Bounds::default()).is_empty());
        }
    }

    #[test]
    fn shadow_and_halo_fade_beyond_the_ink() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui_kit::size(px(32.), px(32.)));
        for color in [0x142279, 0xffffff] {
            let edge = Edge::new(21., STANDARD_OUTLINE, color, false);
            let effect = edge.svg(bounds);
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="32" height="32"><defs><rect id="label" x="8" y="8" width="16" height="16"/></defs>{effect}</svg>"#
            );
            let image = renderer.render_single_frame(svg.as_bytes(), 1.).unwrap();
            let bytes = image.as_bytes(0).unwrap();
            let alpha = |x: usize, y: usize| bytes[(y * 64 + x) * 4 + 3];
            assert!(alpha(15, 32) < 255);
            assert!(alpha(15, 32) > alpha(13, 32));
            assert!(alpha(13, 32) > 0);
            if edge.halo {
                assert!((130..=185).contains(&alpha(15, 32)));
                assert!(alpha(13, 32) < 35);
                assert!(alpha(32, 13).abs_diff(alpha(32, 50)) <= 1);
            } else {
                assert!(alpha(15, 32) >= 200);
                assert!(alpha(32, 50) > alpha(32, 13));
            }
        }
    }

    #[test]
    fn fallback_matches_gradient_stops() {
        for (position, color) in [0., 0.5, 1.].into_iter().zip(VIP) {
            assert_eq!(vip_color(position), rgb(color).into());
        }
    }

    #[test]
    fn escapes_svg_content_and_preserves_the_gradient_across_parts() {
        let mut text = Text {
            jump: None,
            counter: None,
            width: px(120.),
            height: px(20.),
            padding_x: px(0.),
            outline: 1.,
            own: false,
            parts: [0., 80.]
                .map(|x| TextPart {
                    line: Arc::new(LineLayout {
                        font_size: px(20.),
                        width: px(40.),
                        ascent: px(16.),
                        descent: px(4.),
                        runs: Vec::new(),
                        len: 2,
                    }),
                    offset: point(px(x), px(16.)),
                    color: rgb(0xffffff).into(),
                    gradient_width: Some(px(120.)),
                    edge: Edge::new(20., 1., 0xffffff, true),
                    artwork: None,
                    emote: None,
                })
                .into(),
        };
        let cue = Cue {
            occurrences: Default::default(),
            position: 0.,
            mode: app_core::danmaku::Mode::Top,
            font_size: None,
            color: 0xffffff,
            colorful: true,
            parts: Default::default(),
            advanced: None,
            own: false,
        };
        text.prepare_color(&cue, &Font::default(), ["<&", "好"].into_iter());
        let svg = |i: usize| &text.parts[i].artwork.as_ref().unwrap().source.svg;
        assert!(svg(0).contains("&lt;&amp;"));
        assert!(svg(0).contains(r#"x1="8px" x2="128px""#));
        assert!(svg(1).contains(r#"x1="-72px" x2="48px""#));
        for i in 0..2 {
            gpui::SvgRenderer::new(Arc::new(()))
                .parse_svg(svg(i).as_bytes())
                .unwrap();
        }
    }
}
