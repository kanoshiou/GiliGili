use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::SystemTime,
};

use fast_image_resize::{Filter, FilterType};
use gpui_kit::{
    App, Bounds, Div, ObjectFit, Pixels, RenderImage, Size, Window, div, img, point, prelude::*, px,
    rgb, size,
};
use image::{RgbaImage, imageops::fast_blur};
use material_colors::{
    color::Rgb,
    dislike::is_disliked,
    hct::Hct,
    quantize::{Quantizer, QuantizerCelebi},
    score::Score,
    theme::Schemes,
};
use ui_core::preferences::WallpaperAdjustments;

use super::{ImageCache, Palette, cover_size, raster};

const MAX_FILE: u64 = 48 * 1024 * 1024;
const MAX_EDGE: f32 = 4096.;
const MAX_AREA: f32 = 9. * 1024. * 1024.;
const SHARP_STEP: f32 = 256.;
const PREVIEW_EDGE: u32 = 384;
const THUMBNAIL_EDGE: u32 = 112;
const BLUR_REFERENCE: f32 = 1280.;
const MAX_FILTER_STEPS: f32 = 4.;
const VERTICAL_ANCHOR: f32 = 0.4;
const INVALID: &str = "无法解码图片，请选择 JPG、PNG、WebP 或 GIF";
const UNAVAILABLE: &str = "无法读取图片，请重新选择";
const CHANGED: &str = "背景图片已更改，请重新选择";

#[derive(Clone, Copy, PartialEq)]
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

    fn edge(self, source: Size<u32>) -> u32 {
        let longest = source.width.max(source.height);
        let needed = self.viewport.map(|viewport| {
            let bounds = cover_bounds(source, viewport);
            f32::from(bounds.size.width.max(bounds.size.height))
        });
        if self.blur == 0 {
            return needed.map_or(longest, |pixels| {
                let edge = ((pixels / SHARP_STEP).ceil() * SHARP_STEP) as u32;
                edge.max(PREVIEW_EDGE).min(longest)
            });
        }
        let step = BLUR_REFERENCE / (2. * f32::from(self.blur));
        let steps =
            needed.map_or(MAX_FILTER_STEPS, |pixels| (pixels / step).ceil().clamp(1., MAX_FILTER_STEPS));
        let filtered = (steps * step).round() as u32;
        filtered.min(longest.saturating_sub(1)).max(PREVIEW_EDGE).min(longest)
    }

    fn decode_edge(self, source: Size<u32>) -> u32 {
        let edge = self.edge(source);
        if self.blur > 0 && edge > PREVIEW_EDGE {
            (2 * edge).min(source.width.max(source.height))
        } else {
            edge
        }
    }
}

fn source_size((w, h): (u32, u32)) -> Size<u32> {
    let ratio = (MAX_AREA / (w as f32 * h as f32))
        .sqrt()
        .min(1.)
        .min(MAX_EDGE / w.max(h) as f32);
    let edge = |n: u32| (n as f32 * ratio).round().max(1.) as u32;
    size(edge(w), edge(h))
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

#[derive(Clone)]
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
        let file = WallpaperFile::open(path)?;
        let decoded = file.decode(target)?;
        let photo = WallpaperImage::new(file, &decoded).ok_or(INVALID)?;
        if follow_colors {
            photo.prepare_colors();
        }
        photo.frame(target, || Ok(decoded.image))
    }

    pub fn startup(path: &Path, adjustments: WallpaperAdjustments) -> PreparedWallpaper {
        let target = WallpaperTarget { viewport: None, blur: adjustments.blur };
        Self::load(path, target, adjustments.follow_colors)
    }

    pub fn matches(&self, target: WallpaperTarget) -> bool {
        let edge = target.edge(self.source.size);
        self.blur == target.blur && (self.edge == edge || (self.blur > 0 && self.edge > edge))
    }

    pub fn render(&self, target: WallpaperTarget) -> PreparedWallpaper {
        self.source.frame(target, || {
            let size = self.source.size;
            if self.blur == 0 && target.blur > 0 && self.edge >= target.decode_edge(size) {
                return Ok(self.image.clone());
            }
            let decoded = self.source.file.decode(target)?;
            if source_size(decoded.dimensions) != size {
                return Err(CHANGED);
            }
            Ok(decoded.image)
        })
    }

    pub fn replace(displayed: &mut Option<Self>, next: Option<Self>, cx: &mut App) {
        let previous = std::mem::replace(displayed, next);
        let (clear_source, collect) = match (&previous, &*displayed) {
            (None, None) => return,
            (Some(old), Some(new)) if Arc::ptr_eq(&old.source, &new.source) => {
                (false, old.edge.max(new.edge) > PREVIEW_EDGE)
            }
            _ => (true, true),
        };
        cx.defer(move |cx| {
            if let Some(frame) = previous {
                cx.drop_image(frame.image, None);
                if clear_source {
                    cx.drop_image(frame.source.thumbnail.clone(), None);
                }
            }
            if collect {
                ImageCache::schedule_collect(cx);
            }
        });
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
    Some(Palette::schemes(seed))
}

struct WallpaperFile {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl WallpaperFile {
    fn open(path: &Path) -> Result<Self, &'static str> {
        let metadata = path.metadata().map_err(|_| UNAVAILABLE)?;
        if !metadata.is_file() {
            return Err(UNAVAILABLE);
        }
        let len = metadata.len();
        if len > MAX_FILE {
            return Err("请选择不超过 48 MB 的图片");
        }
        Ok(Self {
            path: path.to_owned(),
            len,
            modified: metadata.modified().ok(),
        })
    }

    fn decode(&self, target: WallpaperTarget) -> Result<raster::Decoded, &'static str> {
        let file = File::open(&self.path).map_err(|_| UNAVAILABLE)?;
        let metadata = file.metadata().map_err(|_| UNAVAILABLE)?;
        if metadata.len() != self.len || metadata.modified().ok() != self.modified {
            return Err(CHANGED);
        }
        let mut bytes = Vec::with_capacity(self.len as usize + 1);
        file.take(self.len + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| UNAVAILABLE)?;
        if bytes.len() as u64 != self.len {
            return Err(CHANGED);
        }
        raster::decode(&bytes, |dimensions| {
            let edge = px(target.decode_edge(source_size(dimensions)) as f32);
            (cover_size(edge, edge, 1.), raster::Fit::Inside)
        })
        .ok_or(INVALID)
    }
}

pub struct WallpaperImage {
    file: WallpaperFile,
    size: Size<u32>,
    reduced: RgbaImage,
    pub thumbnail: Arc<RenderImage>,
    has_alpha: bool,
    schemes: OnceLock<Option<Schemes>>,
}

impl WallpaperImage {
    fn new(file: WallpaperFile, decoded: &raster::Decoded) -> Option<Arc<Self>> {
        let has_alpha = decoded.has_alpha;
        let reduced = reduced_copy(&decoded.image, PREVIEW_EDGE, FilterType::Box, has_alpha)?;
        let (w, h) = reduced.dimensions();
        let size = scaled_size(w, h, THUMBNAIL_EDGE);
        let thumbnail = raster::resize_bgra(&reduced, (w, h), size, FilterType::Box, has_alpha)?;
        Some(Arc::new(Self {
            file,
            size: source_size(decoded.dimensions),
            thumbnail: raster::render_bgra(thumbnail),
            reduced,
            has_alpha,
            schemes: OnceLock::new(),
        }))
    }

    pub fn prepare_colors(&self) {
        self.schemes.get_or_init(|| wallpaper_schemes(&self.thumbnail));
    }

    pub fn palette(&self, base: Palette) -> Option<Palette> {
        let schemes = self.schemes.get()?.as_ref()?;
        Some(base.with_wallpaper_scheme(if base.is_dark() {
            &schemes.dark
        } else {
            &schemes.light
        }))
    }

    pub fn colors_ready(&self) -> bool {
        self.schemes.get().is_some()
    }

    fn frame(
        self: &Arc<Self>,
        target: WallpaperTarget,
        original: impl FnOnce() -> Result<Arc<RenderImage>, &'static str>,
    ) -> PreparedWallpaper {
        let edge = target.edge(self.size);
        if target.blur == 0 {
            let image = if edge <= PREVIEW_EDGE {
                raster::render_bgra(self.reduced.clone())
            } else {
                original()?
            };
            return Ok(WallpaperFrame {
                image,
                source: self.clone(),
                edge,
                blur: 0,
                tones: Tones::sample(&self.reduced),
            });
        }
        let sigma = f32::from(target.blur) * edge as f32 / BLUR_REFERENCE;
        let pixels = if edge > PREVIEW_EDGE {
            let image = original()?;
            reduced_copy(&image, edge, gaussian_filter(sigma), self.has_alpha).ok_or(INVALID)?
        } else {
            self.blur_preview(target.blur)
        };
        Ok(WallpaperFrame {
            source: self.clone(),
            edge,
            blur: target.blur,
            tones: Tones::sample(&pixels),
            image: raster::render_bgra(pixels),
        })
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

pub fn navigation_grain(palette: Palette) -> Option<Div> {
    const EDGE: u32 = 128;
    static GRAIN: OnceLock<Arc<RenderImage>> = OnceLock::new();
    let alpha = palette.navigation_fill().a;
    if alpha == 0. {
        return None;
    }
    let grain = GRAIN.get_or_init(|| {
        let mut state = 0x9e3779b9u32;
        raster::render_bgra(RgbaImage::from_fn(EDGE, EDGE, |_, _| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let gray = (state >> 24) as u8;
            image::Rgba([gray, gray, gray, 255])
        }))
    });
    Some(
        div().absolute().inset_0().opacity(0.024 * alpha.sqrt()).child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let edge = px(EDGE as f32 / window.scale_factor());
                    let mut y = bounds.top();
                    while y < bounds.bottom() {
                        let mut x = bounds.left();
                        while x < bounds.right() {
                            let tile = Bounds::new(point(x, y), size(edge, edge));
                            let _ = window.paint_image(
                                bounds,
                                tile,
                                Default::default(),
                                grain.clone(),
                                0,
                                false,
                            );
                            x += edge;
                        }
                        y += edge;
                    }
                },
            )
            .size_full(),
        ),
    )
}

pub fn card_background(palette: Palette) -> Div {
    let (fill, hover) = palette.card_colors();
    let inset = super::rem(-5.);
    let highlight = |alpha: f32| {
        gpui_kit::BoxShadow::new(px(0.55), px(1.), rgb(0xffffff).opacity(0.1 * alpha.sqrt()).into())
            .inset()
    };
    let shadow = gpui_kit::BoxShadow::new(
        px(0.),
        px(2.),
        rgb(0).opacity(if palette.is_dark() { 0.09 } else { 0.13 }).into(),
    )
    .blur_radius(px(5.));
    div()
        .absolute()
        .top(inset)
        .bottom(inset)
        .left(inset)
        .right(inset)
        .rounded(super::rem(9.))
        .border_1()
        .border_color(palette.card_edge(fill))
        .bg(palette.card_material(fill))
        .shadow(vec![highlight(fill.a)])
        .hover(move |card| {
            card.bg(palette.card_material(hover))
                .border_color(palette.card_edge(hover))
                .shadow(vec![highlight(hover.a), shadow])
        })
}

pub fn layer(
    frame: &WallpaperFrame,
    adjustments: WallpaperAdjustments,
    palette: Palette,
    playback: bool,
    viewport: Size<Pixels>,
) -> (Palette, Div) {
    let palette = if adjustments.follow_colors {
        frame
            .source
            .palette(palette)
            .map(|base| base.customized(adjustments.colors(base.mode())))
            .unwrap_or(palette)
    } else {
        palette
    };
    let mut tint = rgb(palette.background);
    if playback && !palette.is_dark() {
        tint = tint.blend(rgb(palette.ink).opacity(0.15));
    }
    let mask = tint.opacity(adjustments.opacity(playback));
    let backdrop = frame.tones.background(palette.is_dark()).blend(mask);
    let palette = palette.with_wallpaper(adjustments, backdrop);
    let bounds = cover_bounds(frame.source.size, viewport);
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

    fn wallpaper(pixels: RgbaImage) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        DynamicImage::from(pixels)
            .write_to(&mut file.as_file(), ImageFormat::Png)
            .unwrap();
        file
    }

    #[test]
    fn startup_frame_is_ready_for_the_first_draw_and_reuses_its_source() {
        let file = wallpaper(RgbaImage::from_pixel(900, 500, Rgba([190, 66, 132, 255])));
        for (blur, follow_colors) in [(0, false), (1, true), (24, true)] {
            let adjustments = WallpaperAdjustments { blur, follow_colors, ..Default::default() };
            let frame = WallpaperFrame::startup(file.path(), adjustments).unwrap();
            assert_eq!(frame.source.colors_ready(), follow_colors);
            assert_eq!(frame.source.size, size(900, 500));
            for viewport in [size(px(560.), px(320.)), size(px(3840.), px(2160.))] {
                let target = WallpaperTarget { viewport: Some(viewport), blur };
                assert!(frame.edge >= target.edge(frame.source.size));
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
        let file = wallpaper(RgbaImage::from_pixel(100, 50, Rgba([20, 170, 85, 255])));
        let original = WallpaperFrame::startup(file.path(), WallpaperAdjustments::default()).unwrap();
        let photo = &original.source;
        for base in [Palette::LIGHT, Palette::DARK] {
            for blur in [0, 24, 60] {
                let viewport = size(px(500. + f32::from(blur) * 10.), px(600.));
                let frame = original
                    .render(WallpaperTarget { viewport: Some(viewport), blur })
                    .unwrap();
                assert!(Arc::ptr_eq(&frame.source, photo));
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
    fn wallpaper_tweaks_apply_before_contrast_adjustment_only_to_the_selected_mode() {
        use ui_core::preferences::ThemeColors;
        let file = wallpaper(RgbaImage::from_pixel(100, 50, Rgba([20, 170, 85, 255])));
        let mut prefs = WallpaperAdjustments { follow_colors: true, ..Default::default() };
        let frame = WallpaperFrame::startup(file.path(), prefs).unwrap();
        let viewport = size(px(500.), px(300.));
        let render = |prefs, base| layer(&frame, prefs, base, false, viewport).0;
        let light = render(prefs, Palette::LIGHT);
        let dark = render(prefs, Palette::DARK);
        prefs.set_colors(
            Palette::LIGHT.mode(),
            ThemeColors {
                accent: Some([175, 0, 80, 255]),
                background: Some([255, 240, 246, 255]),
                ..Default::default()
            },
        );
        let custom = render(prefs, Palette::LIGHT);
        assert!(custom.follows_wallpaper());
        assert_ne!(light.primary_fill(), custom.primary_fill());
        assert_eq!(custom.background, 0xfff0f6);
        assert!(render(prefs, Palette::DARK) == dark);
        prefs.follow_colors = false;
        let preset = render(prefs, Palette::LIGHT);
        assert_eq!(preset.primary_fill(), Palette::LIGHT.primary_fill());
        assert_eq!(preset.background, Palette::LIGHT.background);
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
    fn blurred_wallpaper_releases_sharp_pixels_and_recovers_detail_on_demand() {
        let file = wallpaper(RgbaImage::from_fn(800, 400, |x, _| {
            let shade = if x < 400 { 0 } else { 255 };
            Rgba([shade, shade, shade, 255])
        }));
        let viewport = size(px(800.), px(400.));
        let target = |blur| WallpaperTarget { viewport: Some(viewport), blur };
        let sharp = WallpaperFrame::load(file.path(), target(0), false).unwrap();
        let original = Arc::downgrade(&sharp.image);
        assert_eq!(sharp.image.as_bytes(0).unwrap().len(), 800 * 400 * 4);
        let light_blur = sharp.render(target(1)).unwrap();
        drop(sharp);
        assert!(original.upgrade().is_none());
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
        let blurred = light_blur.render(target(60)).unwrap();
        let photo = &blurred.source;
        assert_eq!(photo.thumbnail.size(0).map(u32::from), size(112, 56));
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
        let restored = blurred.render(target(0)).unwrap();
        assert_eq!(restored.image.as_bytes(0).unwrap()[400 * 4], 255);
        assert!(Arc::ptr_eq(photo, &restored.source));
        assert!(!photo.colors_ready());
        photo.prepare_colors();
        assert!(photo.colors_ready());
        assert!(photo.schemes.get().unwrap().is_none());
        let prefs = WallpaperAdjustments { follow_colors: true, ..Default::default() };
        let fallback = layer(&blurred, prefs, Palette::DARK, false, viewport).0;
        assert!(fallback == dark(prefs.mask));
    }

    #[test]
    fn preview_blurs_do_not_need_the_file_and_missing_detail_does_not_replace_the_frame() {
        let file = wallpaper(RgbaImage::from_pixel(1200, 600, Rgba([190, 66, 132, 255])));
        let target = |blur| WallpaperTarget { viewport: None, blur };
        let decoded = WallpaperFile::open(file.path()).unwrap().decode(target(24)).unwrap();
        assert_eq!(decoded.image.size(0).map(u32::from), size(384, 192));
        let frame = WallpaperFrame::load(file.path(), target(24), false).unwrap();
        drop(file);
        let blurred = frame.render(target(60)).unwrap();
        assert!(blurred.render(target(0)).is_err());
        assert!(blurred.matches(target(60)));
    }

    #[test]
    fn sharp_wallpaper_resizes_in_steps_and_keeps_the_same_preview() {
        let file = wallpaper(RgbaImage::from_pixel(1200, 600, Rgba([190, 66, 132, 255])));
        let target = |width| WallpaperTarget { viewport: Some(size(px(width), px(320.))), blur: 0 };
        let small = WallpaperFrame::load(file.path(), target(650.), false).unwrap();
        assert_eq!(small.image.size(0).map(u32::from), size(768, 384));
        assert!(small.matches(target(700.)));
        assert!(!small.matches(target(1150.)));
        let large = small.render(target(1150.)).unwrap();
        assert_eq!(large.image.size(0).map(u32::from), size(1200, 600));
        assert!(!large.matches(target(650.)));
        let shrunk = large.render(target(650.)).unwrap();
        assert_eq!(shrunk.image.size(0), small.image.size(0));
        assert!(Arc::ptr_eq(&shrunk.source, &small.source));
        std::fs::write(file.path(), b"replaced").unwrap();
        assert_eq!(shrunk.render(target(1150.)).err(), Some(CHANGED));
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
        assert_eq!(at(1200., 675., 0), 1280);
        assert_eq!(at(1210., 675., 0), 1280);
        assert_eq!(at(2400., 1350., 0), 2560);
        assert_eq!(at(900., 1400., 0), 2560);
        assert_eq!(at(4000., 2500., 0), 3840);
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
        let file = wallpaper(RgbaImage::from_fn(200, 100, |x, _| {
            let value = if x < 100 { 0 } else { 255 };
            Rgba([value, value, value, 255])
        }));
        let frame = WallpaperFrame::startup(file.path(), WallpaperAdjustments::default()).unwrap();
        let edge = |blur| frame.source.blur_preview(blur).get_pixel(99, 40)[0];
        assert!(edge(1) > 0 && edge(1) < edge(4));
        assert!(edge(4) < edge(24));
    }

    #[test]
    fn missing_and_invalid_images_are_rejected() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.jpg");
        assert!(WallpaperFrame::startup(&path, WallpaperAdjustments::default()).is_err());
        std::fs::write(&path, b"invalid").unwrap();
        assert!(WallpaperFrame::startup(&path, WallpaperAdjustments::default()).is_err());
    }
}
