use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, OnceLock},
};

use fast_image_resize::{Filter, FilterType};
use gpui_kit::{
    Bounds, Div, ObjectFit, Pixels, RenderImage, Size, Window, div, img, point, prelude::*, px, rgb,
    size,
};
use image::{RgbaImage, imageops::fast_blur};
use material_colors::{
    color::Rgb,
    dislike::is_disliked,
    hct::Hct,
    quantize::{Quantizer, QuantizerCelebi},
    score::Score,
    theme::{Schemes, ThemeBuilder},
};
use ui_core::preferences::WallpaperAdjustments;

use super::{Palette, cover_size, raster};

const MAX_FILE: u64 = 48 * 1024 * 1024;
const MAX_EDGE: f32 = 4096.;
const MAX_AREA: f32 = 9. * 1024. * 1024.;
const PREVIEW_EDGE: u32 = 384;
const THUMBNAIL_EDGE: u32 = 112;
const BLUR_REFERENCE: f32 = 1280.;
const MAX_FILTER_STEPS: f32 = 4.;
const VERTICAL_ANCHOR: f32 = 0.4;

#[derive(Clone, Copy)]
pub struct WallpaperTarget {
    viewport: Option<Size<Pixels>>,
    blur: u8,
}

impl WallpaperTarget {
    pub fn new(window: &Window, blur: u8) -> Self {
        Self {
            viewport: Some(window.viewport_size().map(|edge| edge * window.scale_factor())),
            blur,
        }
    }

    pub fn is_sharp(self) -> bool {
        self.blur == 0
    }

    fn edge(self, source: Size<u32>) -> u32 {
        let longest = source.width.max(source.height);
        if self.is_sharp() {
            return longest;
        }
        let step = BLUR_REFERENCE / (2. * f32::from(self.blur));
        let steps = self.viewport.map_or(MAX_FILTER_STEPS, |viewport| {
            let bounds = cover_bounds(source, viewport);
            let needed = f32::from(bounds.size.width.max(bounds.size.height));
            (needed / step).ceil().clamp(1., MAX_FILTER_STEPS)
        });
        let filtered = (steps * step).round() as u32;
        filtered.min(longest.saturating_sub(1)).max(PREVIEW_EDGE).min(longest)
    }
}

fn cover_bounds(source: Size<u32>, viewport: Size<Pixels>) -> Bounds<Pixels> {
    let aspect = source.width as f32 / source.height as f32;
    let image = size(
        viewport.width.max(viewport.height * aspect),
        viewport.height.max(viewport.width / aspect),
    );
    Bounds::new(
        point(
            (viewport.width - image.width) * 0.5,
            (viewport.height - image.height) * VERTICAL_ANCHOR,
        ),
        image,
    )
}

pub struct WallpaperFrame {
    pub image: Arc<RenderImage>,
    pub source: Arc<WallpaperImage>,
    blur: u8,
    edge: u32,
    tones: Tones,
}

pub type PreparedWallpaper = Result<WallpaperFrame, &'static str>;

impl WallpaperFrame {
    pub fn load(path: &Path, target: WallpaperTarget, follow_colors: bool) -> PreparedWallpaper {
        let photo = WallpaperImage::load(path)?;
        if follow_colors {
            photo.prepare_colors();
        }
        Ok(photo.render(target))
    }

    pub fn startup(path: &Path, adjustments: WallpaperAdjustments) -> PreparedWallpaper {
        let target = WallpaperTarget { viewport: None, blur: adjustments.blur };
        Self::load(path, target, adjustments.follow_colors)
    }

    pub fn matches(&self, target: WallpaperTarget) -> bool {
        self.blur == target.blur && self.edge >= target.edge(self.source.size())
    }
}

#[derive(Clone, Copy)]
struct Tones {
    shadow: u8,
    highlight: u8,
}

impl Tones {
    fn sample(pixels: &RgbaImage) -> Self {
        let mut light = [0u32; 256];
        let mut dark = [0u32; 256];
        let stride = pixels.width().max(pixels.height()).div_ceil(PREVIEW_EDGE).max(1) as usize;
        let mut samples = 0u32;
        for pixel in pixels.rows().step_by(stride).flat_map(|row| row.step_by(stride)) {
            samples += 1;
            let [b, g, r, a] = pixel.0.map(u32::from);
            let value = (54 * r + 183 * g + 19 * b + 128) / 256;
            let over_black = (value * a + 127) / 255;
            dark[over_black as usize] += 1;
            light[(over_black + 255 - a) as usize] += 1;
        }
        let rank = samples.div_ceil(5);
        let mut shadows = 0;
        let mut highlights = 0;
        let shadow = light.iter().position(|n| {
            shadows += n;
            shadows >= rank
        });
        let highlight = dark.iter().rposition(|n| {
            highlights += n;
            highlights >= rank
        });
        Self {
            shadow: shadow.unwrap_or(255) as u8,
            highlight: highlight.unwrap_or(0) as u8,
        }
    }

    fn background(self, dark: bool) -> gpui_kit::Rgba {
        let tone = if dark { self.highlight } else { self.shadow };
        rgb(u32::from(tone) * 0x010101)
    }
}

fn wallpaper_schemes(thumbnail: &RenderImage) -> Option<Schemes> {
    let pixels: Vec<_> = thumbnail
        .as_bytes(0)?
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|&[b, g, r, a]| (a == 255).then_some(Rgb::new(r, g, b)))
        .collect();
    if pixels.is_empty() {
        return None;
    }
    let quantized = QuantizerCelebi::quantize(&pixels, 128);
    let ranked = Score::score(&quantized.color_to_count, None, Some(Rgb::default()), None);
    let seed = ranked.into_iter().find(|color| {
        let hct: Hct = (*color).into();
        hct.get_chroma() >= 12. && !is_disliked(&hct)
    })?;
    Some(ThemeBuilder::with_source(seed).build().schemes)
}

pub struct WallpaperImage {
    pub original: Arc<RenderImage>,
    reduced: RgbaImage,
    tones: Tones,
    pub thumbnail: Arc<RenderImage>,
    has_alpha: bool,
    schemes: OnceLock<Option<Schemes>>,
}

impl WallpaperImage {
    fn load(path: &Path) -> Result<Arc<Self>, &'static str> {
        let unavailable = "无法读取图片，请重新选择";
        if !path.is_file() {
            return Err(unavailable);
        }
        let file = File::open(path).map_err(|_| unavailable)?;
        let mut bytes = Vec::new();
        file.take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err("请选择不超过 48 MB 的图片");
        }
        let invalid = "无法解码图片，请选择 JPG、PNG、WebP 或 GIF";
        let decoded = raster::decode(&bytes, |(w, h)| {
            let ratio = (MAX_AREA / (w as f32 * h as f32)).sqrt().min(1.);
            let edge = |n: u32| px((n as f32 * ratio).min(MAX_EDGE));
            (cover_size(edge(w), edge(h), 1.), raster::Fit::Inside)
        })
        .ok_or(invalid)?;
        Self::from_image(decoded.image, decoded.has_alpha).ok_or(invalid)
    }

    fn from_image(original: Arc<RenderImage>, has_alpha: bool) -> Option<Arc<Self>> {
        let reduced = reduced_copy(&original, PREVIEW_EDGE, FilterType::Box, has_alpha)?;
        let tones = Tones::sample(&reduced);
        let (w, h) = reduced.dimensions();
        let size = scaled_size(w, h, THUMBNAIL_EDGE);
        let thumbnail = raster::resize_bgra(&reduced, (w, h), size, FilterType::Box, has_alpha)?;
        Some(Arc::new(Self {
            original,
            thumbnail: raster::render_bgra(thumbnail),
            reduced,
            tones,
            has_alpha,
            schemes: OnceLock::new(),
        }))
    }

    pub fn prepare_colors(&self) {
        self.schemes.get_or_init(|| wallpaper_schemes(&self.thumbnail));
    }

    pub fn colors_ready(&self) -> bool {
        self.schemes.get().is_some()
    }

    fn size(&self) -> Size<u32> {
        self.original.size(0).map(u32::from)
    }

    pub fn sharp(self: &Arc<Self>) -> WallpaperFrame {
        let size = self.size();
        WallpaperFrame {
            image: self.original.clone(),
            source: self.clone(),
            edge: size.width.max(size.height),
            blur: 0,
            tones: self.tones,
        }
    }

    pub fn render(self: &Arc<Self>, target: WallpaperTarget) -> WallpaperFrame {
        if target.is_sharp() {
            return self.sharp();
        }
        let edge = target.edge(self.size());
        let sigma = f32::from(target.blur) * edge as f32 / BLUR_REFERENCE;
        let pixels = if edge > PREVIEW_EDGE {
            reduced_copy(&self.original, edge, gaussian_filter(sigma), self.has_alpha)
                .unwrap_or_else(|| self.blur_preview(target.blur))
        } else {
            self.blur_preview(target.blur)
        };
        WallpaperFrame {
            source: self.clone(),
            edge,
            blur: target.blur,
            tones: Tones::sample(&pixels),
            image: raster::render_bgra(pixels),
        }
    }

    fn blur_preview(&self, blur: u8) -> RgbaImage {
        let edge = self.reduced.width().max(self.reduced.height());
        let sigma = f32::from(blur) * edge as f32 / BLUR_REFERENCE;
        let mut pixels = fast_blur(&self.reduced, sigma);
        let minimum_sigma = std::f32::consts::SQRT_2;
        if sigma < minimum_sigma {
            let mix = (sigma / minimum_sigma * 256.).round() as u16;
            for (dst, &src) in pixels.iter_mut().zip(self.reduced.as_raw()) {
                *dst = ((u16::from(*dst) * mix + u16::from(src) * (256 - mix) + 128) >> 8) as u8;
            }
        }
        pixels
    }
}

fn gaussian_filter(sigma: f32) -> FilterType {
    let (kernel, radius): (fn(f64) -> f64, f64) = match (sigma * 2.).round() as u32 {
        0..=1 => return FilterType::Gaussian,
        2 => (|x| (-x * x / 2.).exp(), 3.),
        3 => (|x| (-x * x / 4.5).exp(), 4.5),
        _ => (|x| (-x * x / 8.).exp(), 6.),
    };
    Filter::new("wallpaper", kernel, radius)
        .map(FilterType::Custom)
        .unwrap_or(FilterType::Gaussian)
}

fn scaled_size(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let longest = width.max(height);
    let edge = |n: u32| (n * limit.min(longest) / longest).max(1);
    (edge(width), edge(height))
}

fn reduced_copy(
    image: &RenderImage,
    limit: u32,
    filter: FilterType,
    has_alpha: bool,
) -> Option<RgbaImage> {
    let size = image.size(0).map(u32::from);
    raster::resize_bgra(
        image.as_bytes(0)?,
        (size.width, size.height),
        scaled_size(size.width, size.height, limit),
        filter,
        has_alpha,
    )
}

pub fn card_background(palette: Palette) -> Option<Div> {
    let (fill, hover) = palette.card_colors()?;
    let inset = super::rem(-5.);
    Some(
        div()
            .absolute()
            .top(inset)
            .bottom(inset)
            .left(inset)
            .right(inset)
            .rounded(super::rem(9.))
            .bg(fill)
            .hover(move |card| card.bg(hover)),
    )
}

pub fn layer(
    frame: &WallpaperFrame,
    adjustments: WallpaperAdjustments,
    palette: Palette,
    playback: bool,
    viewport: Size<Pixels>,
) -> (Palette, Div) {
    let palette = match frame.source.schemes.get().and_then(Option::as_ref) {
        Some(schemes) if adjustments.follow_colors => palette.with_scheme(if palette.is_dark() {
            &schemes.dark
        } else {
            &schemes.light
        }),
        _ => palette,
    };
    let mut tint = rgb(palette.background);
    if playback && !palette.is_dark() {
        tint = tint.blend(rgb(palette.ink).opacity(0.15));
    }
    let mask = tint.opacity(adjustments.opacity(playback));
    let backdrop = frame.tones.background(palette.is_dark()).blend(mask);
    let palette = palette.with_wallpaper(adjustments, backdrop);
    let bounds = cover_bounds(frame.source.size(), viewport);
    let layer = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            img(frame.image.clone())
                .absolute()
                .left(bounds.origin.x)
                .top(bounds.origin.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .object_fit(ObjectFit::Fill),
        )
        .child(div().absolute().inset_0().bg(mask));
    (palette, layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba};

    #[test]
    fn startup_frame_is_ready_for_the_first_draw_and_reuses_its_source() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let pixels = RgbaImage::from_pixel(900, 500, Rgba([190, 66, 132, 255]));
        DynamicImage::from(pixels)
            .write_to(&mut file.as_file(), ImageFormat::Png)
            .unwrap();

        for (blur, follow_colors) in [(0, false), (1, true), (24, true)] {
            let adjustments = WallpaperAdjustments { blur, follow_colors, ..Default::default() };
            let frame = WallpaperFrame::startup(file.path(), adjustments).unwrap();
            assert_eq!(frame.source.colors_ready(), follow_colors);
            assert_eq!(Arc::ptr_eq(&frame.image, &frame.source.original), blur == 0);
            for viewport in [size(px(560.), px(320.)), size(px(3840.), px(2160.))] {
                assert!(frame.matches(WallpaperTarget { viewport: Some(viewport), blur }));
                for base in [Palette::LIGHT, Palette::DARK] {
                    let (palette, _) = layer(&frame, adjustments, base, false, viewport);
                    assert!(palette.has_wallpaper());
                    assert_eq!(palette.follows_wallpaper(), follow_colors);
                }
            }
        }
    }

    #[test]
    fn wallpaper_colors_use_opaque_bgra_and_reject_neutral_sources() {
        for pixel in [[255, 0, 0, 0], [0, 0, 0, 255], [128, 128, 128, 255], [255; 4]] {
            assert!(
                wallpaper_schemes(&raster::render_bgra(RgbaImage::from_pixel(8, 8, Rgba(pixel))))
                    .is_none()
            );
        }
        let image = RgbaImage::from_fn(80, 32, |x, _| {
            Rgba(if x < 60 {
                [0, 0, 255, 0]
            } else {
                [255, 80, 30, 255]
            })
        });
        let colors = wallpaper_schemes(&raster::render_bgra(image)).unwrap();
        for scheme in [colors.light, colors.dark] {
            assert!(scheme.primary.blue > scheme.primary.red);
        }
    }

    #[test]
    fn wallpaper_colors_survive_blur_resize_and_mode_changes_without_replacing_presets() {
        let reduced = RgbaImage::from_pixel(100, 50, Rgba([85, 170, 20, 255]));
        let photo = WallpaperImage::from_image(raster::render_bgra(reduced), true).unwrap();
        for base in [Palette::LIGHT, Palette::DARK] {
            for blur in [0, 24, 60] {
                let viewport = size(px(500. + f32::from(blur) * 10.), px(600.));
                let frame = photo.render(WallpaperTarget { viewport: Some(viewport), blur });
                assert!(Arc::ptr_eq(&frame.source, &photo));
                for follow_colors in [false, true, false] {
                    let prefs = WallpaperAdjustments { follow_colors, blur, ..Default::default() };
                    if follow_colors {
                        photo.prepare_colors();
                    }
                    let p = layer(&frame, prefs, base, false, viewport).0;
                    assert_eq!(p.follows_wallpaper(), follow_colors);
                    assert!(p.player() == base.player());
                    if follow_colors {
                        let pair = photo.schemes.get().unwrap().as_ref().unwrap();
                        let expected = if base.is_dark() { pair.dark } else { pair.light };
                        assert_eq!(p.primary_fill(), expected.primary.as_u32());
                        assert_ne!(p.primary_fill(), base.accent);
                    } else {
                        assert_eq!(p.primary_fill(), base.accent);
                        assert_eq!(p.background, base.background);
                    }
                }
            }
        }
    }

    #[test]
    fn samples_bgra_and_ignores_small_outliers_and_transparent_pixels() {
        let image = RgbaImage::from_fn(12, 1, |x, _| match x {
            0 => Rgba([0, 0, 0, 255]),
            1 => Rgba([255, 255, 255, 255]),
            2..=6 => Rgba([255, 0, 0, 255]),
            _ => Rgba([0, 0, 255, 255]),
        });
        let tones = Tones::sample(&image);
        assert_eq!((tones.shadow, tones.highlight), (19, 54));
        let clear = Tones::sample(&RgbaImage::from_pixel(10, 10, Rgba([99, 45, 37, 0])));
        assert_eq!((clear.shadow, clear.highlight), (255, 0));
    }

    #[test]
    fn wallpaper_retains_the_original_and_blurs_a_bounded_copy() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let image = RgbaImage::from_fn(800, 400, |x, _| {
            let shade = if x < 400 { 0 } else { 255 };
            Rgba([shade, shade, shade, 255])
        });
        DynamicImage::from(image)
            .write_to(&mut file.as_file(), ImageFormat::Png)
            .unwrap();
        let photo = WallpaperImage::load(file.path()).unwrap();
        assert!(!photo.colors_ready());
        assert_eq!(photo.thumbnail.size(0).map(u32::from), size(112, 56));
        let viewport = size(px(800.), px(400.));
        let target = |blur| WallpaperTarget { viewport: Some(viewport), blur };
        assert!(Arc::ptr_eq(&photo.original, &photo.render(target(0)).image));
        assert_eq!(photo.original.as_bytes(0).unwrap().len(), 800 * 400 * 4);
        let light_blur = photo.render(target(1));
        assert!(light_blur.matches(target(1)));
        assert!(!light_blur.matches(target(0)));
        assert!(
            light_blur.matches(WallpaperTarget { viewport: Some(size(px(600.), px(300.))), blur: 1 })
        );
        let width = u32::from(light_blur.image.size(0).width) as usize;
        assert!(width > 750);
        let pixels = light_blur.image.as_bytes(0).unwrap();
        assert!((1..255).contains(&pixels[width / 2 * 4]));
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[(width - 1) * 4], 255);
        let blurred = photo.render(target(60));
        let bytes = blurred.image.as_bytes(0).unwrap();
        let light = |mask| {
            layer(
                &blurred,
                WallpaperAdjustments { mask, ..Default::default() },
                Palette::LIGHT,
                false,
                viewport,
            )
            .0
        };
        let dark = |mask| {
            layer(
                &blurred,
                WallpaperAdjustments { mask, ..Default::default() },
                Palette::DARK,
                false,
                viewport,
            )
            .0
        };
        assert!(light(0).muted < light(90).muted);
        assert!(dark(0).muted > dark(90).muted);
        assert_eq!(bytes.len(), 384 * 192 * 4);
        assert!((1..255).contains(&bytes[192 * 4]));
        assert_eq!(photo.original.as_bytes(0).unwrap()[400 * 4], 255);
        assert!(!photo.colors_ready());
        photo.prepare_colors();
        assert!(photo.colors_ready());
        assert!(photo.schemes.get().unwrap().is_none());
        let prefs = WallpaperAdjustments { follow_colors: true, ..Default::default() };
        let fallback = layer(&blurred, prefs, Palette::DARK, false, viewport).0;
        assert!(fallback == dark(prefs.mask));
    }

    #[test]
    fn cover_keeps_the_horizontal_center_and_forty_percent_height_fixed() {
        let window = size(px(1200.), px(800.));
        let wide = cover_bounds(size(2400, 1200), window);
        assert_eq!(wide.size, size(px(1600.), px(800.)));
        assert_eq!(wide.origin, point(px(-200.), px(0.)));
        let tall = cover_bounds(size(800, 1200), window);
        assert_eq!(tall.size, size(px(1200.), px(1800.)));
        assert_eq!(tall.origin, point(px(0.), px(-400.)));
        let exact = cover_bounds(size(1800, 1200), window);
        assert_eq!(exact.size, window);
        assert_eq!(exact.origin, point(px(0.), px(0.)));
    }

    #[test]
    fn blur_resolution_accounts_for_the_covered_area_and_display_scale() {
        let source = size(3840, 2160);
        let at = |w, h, blur| WallpaperTarget { viewport: Some(size(px(w), px(h))), blur }.edge(source);
        assert_eq!(at(1200., 675., 0), 3840);
        assert_eq!(at(1200., 675., 1), 1280);
        assert_eq!(at(1210., 675., 1), 1280);
        assert_eq!(at(2400., 1350., 1), 2560);
        assert_eq!(at(900., 1400., 1), 2560);
        assert_eq!(at(3840., 2160., 24), PREVIEW_EDGE);
        assert!((1..60).all(|blur| at(1200., 800., blur) >= at(1200., 800., blur + 1)));
    }

    #[test]
    fn small_wallpapers_are_never_upscaled_during_filtering() {
        let viewport = size(px(1920.), px(1080.));
        let target = WallpaperTarget { viewport: Some(viewport), blur: 1 };
        assert_eq!(target.edge(size(200, 300)), 300);
        assert_eq!(target.edge(size(1, 1)), 1);
        assert_eq!(cover_bounds(size(1, 1), Size::default()).size, Size::default());
    }

    #[test]
    fn light_blur_preserves_details_in_small_sources() {
        let reduced = RgbaImage::from_fn(200, 100, |x, _| {
            let value = if x < 100 { 0 } else { 255 };
            Rgba([value, value, value, 255])
        });
        let photo = WallpaperImage::from_image(raster::render_bgra(reduced), true).unwrap();
        let edge = |blur| photo.blur_preview(blur).get_pixel(99, 40)[0];
        assert!(edge(1) > 0 && edge(1) < edge(4));
        assert!(edge(4) < edge(24));
    }

    #[test]
    fn missing_and_invalid_images_are_rejected() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.jpg");
        assert!(WallpaperImage::load(&path).is_err());
        std::fs::write(&path, b"invalid").unwrap();
        assert!(WallpaperImage::load(&path).is_err());
    }
}
