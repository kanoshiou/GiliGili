use std::{collections::VecDeque, sync::Arc};

use core_graphics::{
    base::kCGImageAlphaPremultipliedLast,
    color_space::CGColorSpace,
    context::{CGContext, CGTextDrawingMode},
    geometry::CGPoint,
};
use core_text::font_descriptor::kCTFontOrientationHorizontal;
use font_kit::{
    family_name::FamilyName,
    properties::{Properties, Weight},
    source::SystemSource,
};
use gpui_kit::{Bounds, Font, Pixels, Point, RenderImage, Rgba, Window, point, px, size};

use super::{Cue, Item, Layout, Part, Text, choose_lane, vip_color};

const BATCH_SECONDS: f64 = 0.8;
const PREPARE_LEAD: f64 = 0.25;
const MAX_BYTES: usize = 6 * 1024 * 1024;
const MAX_LINES: usize = 128;
const MAX_LINE_BYTES: usize = 384 * 1024;

pub(super) struct Face {
    font: font_kit::font::Font,
    next_batch: f64,
    next: usize,
    upcoming: VecDeque<(usize, Item)>,
}

#[derive(Default)]
pub(super) enum Bitmap {
    #[default]
    Native,
    Pending,
    Visible(Line),
}

pub(super) struct Line {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    bytes: usize,
}

impl Face {
    pub(super) fn new(font: &Font) -> Option<Self> {
        let family = FamilyName::Title(font.family.to_string());
        let properties = Properties {
            weight: Weight(font.weight.0),
            ..Default::default()
        };
        let face = SystemSource::new()
            .select_best_match(&[family], &properties)
            .ok()?
            .load()
            .ok()?;
        Some(Self {
            font: face,
            next_batch: 0.,
            next: 0,
            upcoming: VecDeque::new(),
        })
    }

    pub(super) fn matches(&self, text: &Text, parts: &[Part]) -> bool {
        let ([part], [Part::Text(source)]) = (text.parts.as_slice(), parts) else {
            return false;
        };
        let [run] = part.line.runs.as_slice() else {
            return false;
        };
        run.glyphs.len() <= 128
            && !part.has_emoji()
            && run.glyphs.iter().all(|g| {
                source
                    .get(g.index..)
                    .and_then(|s| s.chars().next())
                    .and_then(|ch| self.font.glyph_for_char(ch))
                    == Some(g.id.0)
            })
    }

    pub(super) fn reset(&mut self) {
        self.next_batch = 0.;
        self.next = 0;
        self.upcoming.clear();
    }

    pub(super) fn keep_since(&self, position: f64) -> f64 {
        if self.batch_due(position) {
            position
        } else {
            self.next_batch - BATCH_SECONDS
        }
    }

    fn batch_due(&self, position: f64) -> bool {
        position >= self.next_batch || position + BATCH_SECONDS < self.next_batch
    }

    pub(super) fn take(&mut self, index: usize) -> Option<Item> {
        self.upcoming.pop_front_if(|(at, _)| *at == index).map(|(_, item)| item)
    }

    pub(super) fn paint_upcoming(&self, cues: &[Cue], window: &mut Window) {
        for (index, item) in &self.upcoming {
            if cues[*index].position > self.next_batch {
                break;
            }
            if let Bitmap::Visible(line) = &item.text.bitmap {
                line.park(window);
            }
        }
    }

    fn render(&self, text: &Text, scale: f32, available: usize) -> Option<Line> {
        let [part] = text.parts.as_slice() else {
            return None;
        };
        let [run] = part.line.runs.as_slice() else {
            return None;
        };
        let font = self
            .font
            .native_font()
            .clone_with_font_size(f64::from(f32::from(part.line.font_size) * scale));
        let mut ids = Vec::with_capacity(run.glyphs.len());
        let mut positions = Vec::with_capacity(run.glyphs.len());
        let mut left = f64::INFINITY;
        let mut top = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        for glyph in &run.glyphs {
            let id = u16::try_from(glyph.id.0).ok()?;
            let rect = font.get_bounding_rects_for_glyphs(kCTFontOrientationHorizontal, &[id]);
            if rect.size.width == 0. || rect.size.height == 0. {
                continue;
            }
            let pos = glyph.position + part.offset;
            let x = f64::from(f32::from(text.padding_x + pos.x) * scale);
            let y = f64::from(f32::from(pos.y) * scale);
            let x0 = x + rect.origin.x;
            let y1 = y - rect.origin.y;
            left = left.min(x0);
            top = top.min(y1 - rect.size.height);
            right = right.max(x0 + rect.size.width);
            bottom = bottom.max(y1);
            positions.push(CGPoint::new(x, y));
            ids.push(id);
        }
        let edge = part.edge;
        let stroke = f64::from(edge.width * scale);
        let pad = stroke.ceil() + 1.;
        let left = left.floor() - pad;
        let top = top.floor() - pad;
        let width = (right.ceil() + pad - left) as usize;
        let height = (bottom.ceil() + pad - top) as usize;
        if width == 0 || height == 0 || width > 2048 || height > 256 {
            return None;
        }
        let bytes = width * height * 4;
        if bytes > available.min(MAX_LINE_BYTES) {
            return None;
        }
        for p in &mut positions {
            p.x -= left;
            p.y = height as f64 - (p.y - top);
        }
        let mut buffer = image::RgbaImage::new(width as u32, height as u32);
        let context = CGContext::create_bitmap_context(
            Some(buffer.as_mut_ptr().cast()),
            width,
            height,
            8,
            width * 4,
            &CGColorSpace::create_device_rgb(),
            kCGImageAlphaPremultipliedLast,
        );
        context.set_should_smooth_fonts(false);
        context.set_should_antialias(true);
        context.set_should_subpixel_position_fonts(true);
        context.set_should_subpixel_quantize_fonts(false);
        context.set_text_drawing_mode(CGTextDrawingMode::CGTextFill);
        let fill =
            |color: Rgba| context.set_rgb_fill_color(color.r.into(), color.g.into(), color.b.into(), 1.);
        if let Some(span) = part.gradient_width {
            for (id, pos) in ids.iter().zip(&positions) {
                let x = px((pos.x + left) as f32 / scale) - text.padding_x;
                fill(vip_color((x + part.line.font_size * 0.5) / span.max(px(1.))).into());
                font.draw_glyphs(std::slice::from_ref(id), std::slice::from_ref(pos), context.clone());
            }
        } else {
            fill(part.color.into());
            font.draw_glyphs(&ids, &positions, context.clone());
        }
        drop(context);
        if stroke > 0. {
            outline(&mut buffer, stroke as f32, edge.stroke_alpha, edge.halo);
        }
        for pixel in buffer.as_chunks_mut::<4>().0 {
            gpui::swap_rgba_pa_to_bgra(pixel);
        }
        let bounds = Bounds::new(
            point(px(left as f32 / scale), px(top as f32 / scale)),
            size(px(width as f32 / scale), px(height as f32 / scale)),
        );
        Some(Line {
            image: Arc::new(RenderImage::new([image::Frame::new(buffer)])),
            bounds,
            bytes,
        })
    }
}

impl Layout {
    pub(super) fn prepare_bitmaps(&mut self, window: &Window) {
        let Some(Some(face)) = self.raster.get_mut() else {
            return;
        };
        let position = self.position;
        if face.batch_due(position) {
            face.next_batch = position + BATCH_SECONDS;
        }
        face.next = face.next.max(self.next);
        let prepare_until = if position + PREPARE_LEAD >= face.next_batch {
            face.next_batch + BATCH_SECONDS
        } else {
            face.next_batch
        };
        if self.cues.get(face.next).is_none_or(|cue| cue.position > prepare_until)
            && !self
                .active
                .iter()
                .any(|item| matches!(item.text.bitmap, Bitmap::Pending))
        {
            return;
        }
        let mut bytes = 0;
        let mut count = 0;
        for text in self
            .active
            .iter()
            .chain(face.upcoming.iter().map(|(_, item)| item))
            .map(|item| &item.text)
        {
            if let Bitmap::Visible(line) = &text.bitmap {
                bytes += line.bytes;
                count += 1;
            }
        }
        let mut remaining = 4;
        for item in &mut self.active {
            if matches!(item.text.bitmap, Bitmap::Pending) {
                item.text.bitmap = Bitmap::Native;
                if remaining > 0 && count < MAX_LINES {
                    remaining -= 1;
                    if let Some(line) = face.render(&item.text, self.scale, MAX_BYTES - bytes) {
                        count += 1;
                        bytes += line.bytes;
                        item.text.bitmap = Bitmap::Visible(line);
                    }
                }
            }
        }
        while remaining > 0 && count < MAX_LINES {
            let index = face.next;
            let Some(cue) = self.cues.get(index).filter(|cue| cue.position <= prepare_until) else {
                break;
            };
            face.next += 1;
            if cue.advanced.is_some()
                || !matches!(cue.parts.as_slice(), [Part::Text(label)] if label.len() <= 512)
            {
                continue;
            }
            remaining -= 1;
            let Some(mut item) =
                Item::new(cue, self.style, self.duration, &self.font, self.size.width, window)
            else {
                continue;
            };
            if !(cue.own || self.style.massive && item.motion.velocity != 0.) {
                let occupied = self.active.iter().chain(face.upcoming.iter().map(|(_, item)| item));
                if !choose_lane(&mut item.motion, occupied, self.size.height, self.style, false) {
                    continue;
                }
            }
            if face.matches(&item.text, &cue.parts)
                && let Some(line) = face.render(&item.text, self.scale, MAX_BYTES - bytes)
            {
                count += 1;
                bytes += line.bytes;
                item.text.bitmap = Bitmap::Visible(line);
                face.upcoming.push_back((index, item));
            }
        }
    }
}

fn spread_alpha(mask: &mut [u8], pixels: &[[u8; 4]], weight: u8) {
    #[cfg(target_arch = "aarch64")]
    let (mask, pixels) = {
        use std::arch::aarch64::*;
        let (rows, tail) = mask.as_chunks_mut::<16>();
        let (blocks, rest) = pixels.as_chunks::<16>();
        for (row, block) in rows.iter_mut().zip(blocks) {
            unsafe {
                let scale = |alpha| {
                    let product = vmull_u8(alpha, vdup_n_u8(weight));
                    let biased = vaddq_u16(product, vdupq_n_u16(128));
                    vshrn_n_u16::<8>(vsraq_n_u16::<8>(biased, biased))
                };
                let alpha = vld4q_u8(block.as_ptr().cast()).3;
                let scaled = vcombine_u8(scale(vget_low_u8(alpha)), scale(vget_high_u8(alpha)));
                let old = vld1q_u8(row.as_ptr());
                vst1q_u8(row.as_mut_ptr(), vmaxq_u8(old, scaled));
            }
        }
        (tail, rest)
    };
    for (dest, pixel) in mask.iter_mut().zip(pixels) {
        let scaled = (u16::from(pixel[3]) * u16::from(weight) + 127) / 255;
        *dest = (*dest).max(scaled as u8);
    }
}

fn outline(buffer: &mut image::RgbaImage, radius: f32, opacity: f32, halo: bool) {
    let width = buffer.width() as usize;
    let pixels = buffer.as_chunks_mut::<4>().0;
    let mut mask = vec![0u8; pixels.len()];
    let mut spread = |offset: usize, coverage: f32| {
        let weight = (255. * coverage.clamp(0., 1.)).round() as u8;
        let len = pixels.len() - offset;
        spread_alpha(&mut mask[..len], &pixels[offset..], weight);
        spread_alpha(&mut mask[offset..], &pixels[..len], weight);
    };
    for step in 1..=radius.ceil() as usize {
        let coverage = radius - (step - 1) as f32;
        spread(step, coverage);
        spread(width * step, coverage);
        let diagonal = radius * std::f32::consts::FRAC_1_SQRT_2 - (step - 1) as f32;
        if diagonal > 0. {
            spread((width - 1) * step, diagonal);
            spread((width + 1) * step, diagonal);
        }
    }
    let alpha = (opacity * 255.).round() as u32;
    for (pixel, mask) in pixels.iter_mut().zip(mask) {
        let extra = ((u32::from(mask) * alpha * u32::from(255 - pixel[3]) + 32512) / 65025) as u8;
        pixel[3] += extra;
        if halo {
            for channel in &mut pixel[..3] {
                *channel = channel.saturating_add(extra);
            }
        }
    }
}

impl Line {
    pub(super) fn park(&self, window: &mut Window) {
        let clip = window.content_mask().bounds;
        self.paint(clip.bottom_right() - self.bounds.origin + point(px(1.), px(1.)), window);
    }

    pub(super) fn paint(&self, origin: Point<Pixels>, window: &mut Window) -> bool {
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        window
            .paint_image(bounds, bounds, Default::default(), self.image.clone(), 0, false)
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{App, Context, IntoElement, Render, Styled, TestAppContext, TestDispatcher, canvas};

    #[test]
    fn outline_coverage_matches_scalar_for_every_alpha_and_weight() {
        let pixels = (0..=255).chain(0..13).map(|a| [19, 31, 127, a]).collect::<Vec<_>>();
        for weight in 0..=255 {
            let mut mask = vec![0; pixels.len()];
            spread_alpha(&mut mask, &pixels, weight);
            for (value, pixel) in mask.iter().zip(&pixels) {
                assert_eq!(u16::from(*value), (u16::from(pixel[3]) * u16::from(weight) + 127) / 255);
            }
        }
    }

    fn sample(rgb: u32, gradient: bool) -> (Face, Text) {
        use super::super::{TextPart, color};
        use gpui::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedGlyphs, ShapedRun};
        let font = SystemSource::new()
            .select_by_postscript_name("Helvetica")
            .unwrap()
            .load()
            .unwrap();
        let id = FontId(0);
        let face = Face {
            font: font.clone(),
            next_batch: 0.,
            next: 0,
            upcoming: VecDeque::new(),
        };
        let glyphs = ShapedGlyphs::from_vec(
            "MWM"
                .char_indices()
                .map(|(index, ch)| ShapedGlyph {
                    index,
                    id: GlyphId(font.glyph_for_char(ch).unwrap()),
                    position: point(px(index as f32 * 24.), px(0.)),
                    is_emoji: false,
                })
                .collect(),
        );
        let layout = Arc::new(LineLayout {
            font_size: px(21.),
            width: px(72.),
            ascent: px(18.),
            descent: px(4.),
            runs: vec![ShapedRun { font_id: id, glyphs }],
            len: 3,
        });
        let text = Text {
            bitmap: Default::default(),
            jump: None,
            counter: None,
            parts: vec![TextPart {
                line: layout.clone(),
                offset: point(px(0.), px(18.)),
                color: gpui::rgb(rgb).into(),
                gradient_width: gradient.then_some(px(72.)),
                edge: color::Edge::new(21., color::STANDARD_OUTLINE, rgb, gradient),
                emote: None,
            }],
            width: px(72.),
            height: px(24.),
            padding_x: px(0.),
            outline: color::STANDARD_OUTLINE,
            own: false,
        };
        (face, text)
    }

    #[test]
    fn raster_keeps_contrasting_edges_and_gradient_inside_budget() {
        for (rgb, gradient) in [(0xffffff, false), (0, false), (0xffffff, true)] {
            let (face, text) = sample(rgb, gradient);
            assert!(face.matches(&text, &[Part::Text("MWM".into())]));
            assert!(!face.matches(&text, &[Part::Text("ABC".into())]));
            let line = face.render(&text, 2., MAX_LINE_BYTES).unwrap();
            assert!(face.render(&text, 2., line.bytes - 1).is_none());
            let data = line.image.as_bytes(0).unwrap();
            let pixels = data.as_chunks::<4>().0;
            assert_eq!(line.bytes, data.len());
            assert!(pixels.iter().any(|p| p[3] > 100 && p[0] < 8 && p[2] < 8));
            if gradient {
                assert!(pixels.iter().any(|p| p[3] > 240 && p[0] > p[2]));
                assert!(pixels.iter().any(|p| p[3] > 240 && p[0] < p[2]));
            } else {
                assert!(pixels.iter().any(|p| p[3] > 100 && p[0] > 245 && p[2] > 245));
            }
        }
    }

    #[test]
    fn visible_lines_keep_the_same_pixels_and_baseline_until_exit() {
        use super::super::{Item, Mode, Motion, tests::layout};
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.add_empty_window().update(|window, cx| {
            for scale in [1., 2.] {
                for (color, vip) in [(0xffffff, false), (0x0a1130, false), (0, false), (0xffffff, true)]
                {
                    let mut layout = layout();
                    layout.position = 0.;
                    layout.scale = scale;
                    let (face, mut text) = sample(color, vip);
                    let motion = Motion::new(0., Mode::Scroll, &text, layout.size.width, layout.style);
                    let end = motion.end;
                    text.bitmap = Bitmap::Pending;
                    layout.active.push(Item { id: None, motion, text });
                    layout.raster = std::cell::OnceCell::from(Some(face));
                    let mut pixels = None;
                    for position in [0.01, 0.80, 0.82, 1.63, end - 0.7, end - 0.01] {
                        layout.update(position, None, window, cx);
                        let Bitmap::Visible(line) = &layout.active[0].text.bitmap else {
                            panic!("unexpected native fallback at {position}");
                        };
                        let expected = pixels.get_or_insert_with(|| {
                            (line.bounds, line.image.as_bytes(0).unwrap().to_vec())
                        });
                        assert_eq!(line.bounds, expected.0);
                        assert_eq!(line.image.as_bytes(0).unwrap(), expected.1);
                    }
                    layout.update(end + 1., None, window, cx);
                    assert!(layout.active.is_empty());
                }
            }
        });
    }

    struct Scroll {
        lines: Vec<Arc<RenderImage>>,
        frame: usize,
    }

    impl Render for Scroll {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let lines = self.lines.clone();
            let frame = self.frame;
            canvas(
                |_, _, _| (),
                move |_, _, window, _: &mut App| {
                    for (i, image) in lines.into_iter().enumerate() {
                        let origin = point(
                            px(((i % 8 * 100 + 800 - frame) % 800) as f32),
                            px((i / 8 * 32) as f32),
                        );
                        let bounds = Bounds::new(origin, size(px(96.), px(30.)));
                        window
                            .paint_image(bounds, bounds, Default::default(), image, 0, false)
                            .unwrap();
                    }
                },
            )
            .size_full()
        }
    }

    #[test]
    fn scrolling_images_release_atlas_entries_after_replacement_and_clear() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let image = || Arc::new(RenderImage::new([image::Frame::new(image::RgbaImage::new(96, 30))]));
        let (view, cx) = app.add_window_view(|_, _| Scroll {
            lines: (0..80).map(|_| image()).collect(),
            frame: 0,
        });
        cx.run_until_parked();
        let mut retired = Vec::new();
        for frame in 1..=180 {
            cx.update(|_, cx| {
                view.update(cx, |scroll, cx| {
                    let slot = &mut scroll.lines[frame % 80];
                    retired.push(slot.id);
                    *slot = image();
                    scroll.frame = frame;
                    cx.notify();
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert!(
                    view.read(cx)
                        .lines
                        .iter()
                        .all(|line| window.has_image_atlas_entry(line))
                );
                if frame > 2 {
                    assert!(!window.has_image_frame_atlas_entry(retired[frame - 3], 0));
                }
            });
        }
        cx.update(|_, cx| {
            view.update(cx, |scroll, cx| {
                retired.extend(scroll.lines.drain(..).map(|line| line.id));
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, _| {
            assert!(retired.into_iter().all(|id| !window.has_image_frame_atlas_entry(id, 0)));
        });
    }
}
