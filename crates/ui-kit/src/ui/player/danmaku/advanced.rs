use std::{fmt::Write as _, num::NonZeroU32};

use app_core::danmaku::Advanced;
use gpui_kit::{App, Bounds, Font, FontWeight, Hsla, Pixels, Point, Window, point, px, rgb, size};

use super::{Cue, Text, TextPart, shape};
use crate::ui::theme::InterfaceFonts;

const SHADOW_OFFSETS: [(f32, f32); 4] = [(1., 0.), (0., 1.), (0., -1.), (-1., 0.)];

fn advanced_font(requested: Option<&str>, installed: &[String], fallback: &Font) -> Font {
    let family = requested.and_then(|name| {
        let alternatives: &[&str] = match name {
            "SimSun" | "NSimSun" | "宋体" => &["SimSun", "宋体", "Songti SC", "Noto Serif CJK SC"],
            "FangSong" | "仿宋" => &["FangSong", "仿宋", "STFangsong"],
            "SimHei" | "黑体" => &["SimHei", "黑体", "PingFang SC", "Noto Sans CJK SC"],
            _ => &[],
        };
        std::iter::once(name)
            .chain(alternatives.iter().copied())
            .find_map(|candidate| installed.iter().find(|s| s.eq_ignore_ascii_case(candidate)))
    });
    Font {
        family: family.map_or_else(|| fallback.family.clone(), |name| name.clone().into()),
        weight: FontWeight::BOLD,
        ..Font::default()
    }
}

pub(super) enum AdvancedText {
    Plain { text: Text, shadow: Option<Hsla> },
    Rotated(RotatedText),
}

impl AdvancedText {
    pub(super) fn extent(&self) -> [f32; 2] {
        match self {
            Self::Plain { text, .. } => [text.width.into(), text.height.into()],
            Self::Rotated(text) => text.extent,
        }
    }

    pub(super) fn new(cue: &Cue, motion: &Advanced, fallback: &Font, window: &Window, cx: &App) -> Self {
        let installed = cx
            .try_global::<InterfaceFonts>()
            .map_or(&[][..], InterfaceFonts::installed_families);
        let font = advanced_font(motion.family.as_deref(), installed, fallback);
        let font_size = cue.font_size.map_or(36, NonZeroU32::get).min(256) as f32;
        let shadow = motion
            .outline
            .then(|| rgb(if cue.color == 0 { 0xffffff } else { 0 }).into());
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
                line,
                offset: point(px(0.), baseline),
                color,
                gradient: false,
                emote: None,
            });
        }
        let text = Text {
            counter: None,
            parts,
            width,
            height,
            padding_x: px(0.),
            outline: 0.,
            own: false,
        };
        if motion.rotation == 0. && motion.horizontal_scale == 1. {
            Self::Plain { text, shadow }
        } else {
            Self::Rotated(RotatedText::new(&text, motion, font_size, &font, color, shadow))
        }
    }

    pub(super) fn bounds(&self, origin: Point<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Plain { text, .. } => text.bounds(origin),
            Self::Rotated(text) => Bounds::new(origin + text.bounds.origin, text.bounds.size),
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
            Self::Plain { text, shadow } => {
                if let Some(color) = shadow {
                    let clip = window.content_mask().bounds;
                    for part in &text.parts {
                        let line = &part.line;
                        let visible = clip.dilate(line.font_size);
                        for run in &line.runs {
                            for glyph in &run.glyphs {
                                let at = origin + part.offset + glyph.position;
                                if glyph.is_emoji || !visible.contains(&at) {
                                    continue;
                                }
                                for (x, y) in SHADOW_OFFSETS {
                                    let _ = window.paint_glyph(
                                        at + point(px(x), px(y)),
                                        run.font_id,
                                        glyph.id,
                                        line.font_size,
                                        color.opacity(opacity),
                                    );
                                }
                            }
                        }
                    }
                }
                text.paint(origin, opacity, false, window);
            }
            Self::Rotated(text) => text.paint(origin, opacity, window, cx),
        }
    }
}

pub(super) struct RotatedText {
    extent: [f32; 2],
    bounds: Bounds<Pixels>,
    color: Hsla,
    fill: SvgMask,
    shadow: Option<Hsla>,
}

impl RotatedText {
    fn new(
        text: &Text,
        motion: &Advanced,
        font_size: f32,
        font: &Font,
        color: Hsla,
        shadow: Option<Hsla>,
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
        let padding = 2. + font_size * 0.15;
        let left = min.x - padding;
        let top = min.y - padding;
        let width = (max.x - min.x + padding * 2.).ceil();
        let height = (max.y - min.y + padding * 2.).ceil();
        let bounds = Bounds::new(point(px(left), px(top)), size(px(width), px(height)));
        let mut lines = String::new();
        for (line, part) in motion.text.lines().zip(&text.parts) {
            let baseline = f32::from(part.offset.y);
            let _ = write!(lines, "<text x=\"0\" y=\"{baseline}\">");
            for character in line.chars() {
                match character {
                    '&' => lines.push_str("&amp;"),
                    '<' => lines.push_str("&lt;"),
                    '>' => lines.push_str("&gt;"),
                    character if !character.is_control() => lines.push(character),
                    _ => lines.push(' '),
                }
            }
            lines.push_str("</text>");
        }
        let family = font
            .family
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;");
        let weight = font.weight.0;
        let fill = SvgMask::new(format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{left} {top} {width} {height}"><g transform="rotate({rotation}) scale({scale} 1)" font-family="{family}, sans-serif" font-size="{font_size}" font-weight="{weight}" xml:space="preserve" fill="white">{lines}</g></svg>"#
        ));
        Self { bounds, extent, color, fill, shadow }
    }

    fn paint(&self, origin: Point<Pixels>, opacity: f32, window: &mut Window, cx: &gpui_kit::App) {
        if opacity <= 0. {
            return;
        }
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        if !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        if let Some(shadow) = self.shadow {
            for (x, y) in SHADOW_OFFSETS {
                let shifted = Bounds::new(bounds.origin + point(px(x), px(y)), bounds.size);
                self.fill.paint(shifted, shadow.opacity(opacity), window, cx);
            }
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
        let installed = ["Songti SC".to_owned(), "SimHei".to_owned()];
        let resolve = |name| advanced_font(Some(name), &installed, &fallback);
        assert_eq!(resolve("simhei").family.as_ref(), "SimHei");
        assert_eq!(resolve("SimSun").family.as_ref(), "Songti SC");
        assert_eq!(resolve("missing").family, fallback.family);
        assert_eq!(resolve("missing").weight, FontWeight::BOLD);
    }
}
