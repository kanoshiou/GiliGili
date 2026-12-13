use std::{fmt::Write as _, num::NonZeroU32};

use app_core::danmaku::Advanced;
use gpui_kit::{App, Bounds, Font, Hsla, Pixels, Point, Window, point, px, rgb, size};

use super::{
    Cue, Text, TextPart,
    color::{Edge, STANDARD_OUTLINE, escape},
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
    Vector(VectorText),
}

impl AdvancedText {
    pub(super) fn extent(&self) -> [f32; 2] {
        match self {
            Self::Plain(text) => [text.width.into(), text.height.into()],
            Self::Vector(text) => text.extent,
        }
    }

    pub(super) fn new(cue: &Cue, motion: &Advanced, fallback: &Font, window: &Window, cx: &App) -> Self {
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
        if transformed || (!opaque && motion.outline && !text.parts.iter().any(TextPart::has_emoji)) {
            Self::Vector(VectorText::new(&text, motion, font_size, &font, color, edge))
        } else {
            if opaque && (motion.outline || cue.colorful) {
                text.prepare_color(cue, &font, motion.text.lines());
            }
            Self::Plain(text)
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
    color: Hsla,
    fill: SvgMask,
    outline: Option<(SvgMask, Hsla)>,
}

impl VectorText {
    fn new(
        text: &Text,
        motion: &Advanced,
        font_size: f32,
        font: &Font,
        color: Hsla,
        edge: Edge,
    ) -> Self {
        let rotation = motion.rotation;
        let scale = motion.horizontal_scale;
        let (sin, cos) = rotation.to_radians().sin_cos();
        let width = f32::from(text.width);
        let height = f32::from(text.height);
        let extent = [width, height];
        let mut min = point(0_f32, 0_f32);
        let mut max = min;
        for (x, y) in [(0., height), (width, 0.), (width, height)] {
            let x = x * scale;
            let at = point(x * cos - y * sin, x * sin + y * cos);
            min = point(min.x.min(at.x), min.y.min(at.y));
            max = point(max.x.max(at.x), max.y.max(at.y));
        }
        let padding = edge.padding() + font_size * 0.2;
        let left = min.x - padding;
        let top = min.y - padding;
        let width = (max.x - min.x + padding * 2.).ceil();
        let height = (max.y - min.y + padding * 2.).ceil();
        let bounds = Bounds::new(point(px(left), px(top)), size(px(width), px(height)));
        let mut lines = String::new();
        for (line, part) in motion.text.lines().zip(&text.parts) {
            let baseline = f32::from(part.offset.y);
            let length = part.line.width;
            let label = escape(&line.replace(char::is_control, " "));
            let _ = write!(
                lines,
                r#"<text x="0" y="{baseline}" textLength="{length}" lengthAdjust="spacingAndGlyphs">{label}</text>"#
            );
        }
        let family = escape(&font.family);
        let weight = font.weight.0;
        let svg = |body: &str| {
            SvgMask::new(format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{width}" height="{height}" viewBox="{left} {top} {width} {height}"><defs><g id="label" transform="rotate({rotation}) scale({scale} 1)" font-family="{family}, sans-serif" font-size="{font_size}" font-weight="{weight}" xml:space="preserve">{lines}</g></defs>{body}</svg>"##
            ))
        };
        let fill = svg(r##"<use xlink:href="#label" fill="white"/>"##);
        let outline = motion.outline.then(|| {
            let ink = rgb(if edge.halo { 0xffffff } else { 0 }).into();
            let effect = edge.svg(bounds);
            let mask = svg(&format!(
                r##"<mask id="edge" maskUnits="userSpaceOnUse" x="{left}" y="{top}" width="{width}" height="{height}"><rect x="{left}" y="{top}" width="{width}" height="{height}" fill="white"/><use xlink:href="#label" fill="black"/></mask><g mask="url(#edge)">{effect}</g>"##
            ));
            (mask, ink)
        });
        Self { bounds, extent, color, fill, outline }
    }

    fn paint(&self, origin: Point<Pixels>, opacity: f32, window: &mut Window, cx: &gpui_kit::App) {
        if opacity <= 0. {
            return;
        }
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        if !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        if let Some((outline, ink)) = &self.outline {
            outline.paint(bounds, ink.opacity(opacity), window, cx);
        }
        self.fill.paint(bounds, self.color.opacity(opacity), window, cx);
    }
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

    fn paint(&self, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window, cx: &gpui_kit::App) {
        let _ = window.paint_svg(
            bounds,
            self.key.clone(),
            Some(self.data.as_bytes()),
            gpui_kit::TransformationMatrix::unit(),
            color,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
