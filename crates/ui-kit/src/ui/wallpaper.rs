use std::{fs::File, io::Read, path::Path, sync::Arc};

use gpui_kit::{Div, ObjectFit, RenderImage, div, img, prelude::*, px, rgb};
use image::{RgbaImage, imageops::fast_blur};
use ui_core::preferences::WallpaperAdjustments;

use super::{Palette, cover_size, raster};

const MAX_FILE: u64 = 48 * 1024 * 1024;

#[derive(Clone)]
pub struct WallpaperFrame {
    pub image: Arc<RenderImage>,
    tones: Tones,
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
        for pixel in pixels.pixels() {
            let [b, g, r, a] = pixel.0.map(u32::from);
            let value = (54 * r + 183 * g + 19 * b + 128) / 256;
            let over_black = (value * a + 127) / 255;
            dark[over_black as usize] += 1;
            light[(over_black + 255 - a) as usize] += 1;
        }
        let rank = (pixels.width() * pixels.height()).div_ceil(5);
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

pub struct WallpaperImage {
    pub original: Arc<RenderImage>,
    reduced: RgbaImage,
}

impl WallpaperImage {
    pub fn load(path: &Path) -> Result<Self, &'static str> {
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
        let decoded =
            raster::decode(&bytes, |_| (cover_size(px(2560.), px(2560.), 1.), raster::Fit::Inside))
                .ok_or(invalid)?;
        let original = decoded.image;
        let size = original.size(0).map(u32::from);
        let scale = (384. / size.width.max(size.height) as f32).min(1.);
        let edge = |n: u32| (n as f32 * scale).round().max(1.) as u32;
        let reduced = raster::reduce_bgra(
            original.as_bytes(0).ok_or(invalid)?,
            size.width,
            size.height,
            edge(size.width),
            edge(size.height),
        )
        .ok_or(invalid)?;
        Ok(Self { original, reduced })
    }

    pub fn blurred(&self, blur: u8) -> WallpaperFrame {
        if blur == 0 {
            return WallpaperFrame {
                image: self.original.clone(),
                tones: Tones::sample(&self.reduced),
            };
        }
        let length = self.reduced.width().max(self.reduced.height()) as f32;
        let sigma = (f32::from(blur) * length / 1280.).max(0.6);
        let pixels = fast_blur(&self.reduced, sigma);
        WallpaperFrame {
            tones: Tones::sample(&pixels),
            image: raster::render_bgra(pixels),
        }
    }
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
    frame: WallpaperFrame,
    adjustments: WallpaperAdjustments,
    palette: Palette,
    playback: bool,
) -> (Palette, Div) {
    let mut tint = rgb(palette.background);
    if playback && !palette.is_dark() {
        tint = tint.blend(rgb(palette.ink).opacity(0.15));
    }
    let mask = tint.opacity(adjustments.opacity(playback));
    let backdrop = frame.tones.background(palette.is_dark()).blend(mask);
    let palette = palette.with_wallpaper(adjustments, backdrop);
    let layer = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            img(frame.image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
        .child(div().absolute().inset_0().bg(mask));
    (palette, layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba};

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
        assert!(Arc::ptr_eq(&photo.original, &photo.blurred(0).image));
        assert_eq!(photo.original.as_bytes(0).unwrap().len(), 800 * 400 * 4);
        let blurred = photo.blurred(60);
        let bytes = blurred.image.as_bytes(0).unwrap();
        let light = |mask| {
            layer(
                blurred.clone(),
                WallpaperAdjustments { mask, ..Default::default() },
                Palette::LIGHT,
                false,
            )
            .0
        };
        let dark = |mask| {
            layer(
                blurred.clone(),
                WallpaperAdjustments { mask, ..Default::default() },
                Palette::DARK,
                false,
            )
            .0
        };
        assert!(light(0).muted < light(90).muted);
        assert!(dark(0).muted > dark(90).muted);
        assert_eq!(bytes.len(), 384 * 192 * 4);
        assert!((1..255).contains(&bytes[192 * 4]));
        assert_eq!(photo.original.as_bytes(0).unwrap()[400 * 4], 255);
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
