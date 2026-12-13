use std::{io::Cursor, sync::Arc, time::Duration};

use gpui_kit::{App, ObjectFit, RenderImage, Window};
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageFormat, ImageReader,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
};
use smallvec::SmallVec;

use super::{CoverImage, CoverSource, CoverVariant, image_cache::ImageCache};

const MAX_SOURCE_EDGE: u32 = 2048;
const MAX_EDGE: std::num::NonZeroU16 = std::num::NonZeroU16::new(128).unwrap();
const MAX_FRAMES: usize = 100;
const MAX_DECODED_BYTES: usize = 4 * 1024 * 1024;
const MIN_DELAY: Duration = Duration::from_millis(20);

fn source(url: &Arc<str>) -> CoverSource {
    CoverSource { url: url.clone(), variant: CoverVariant::Emote }
}

pub(super) fn warm(url: &Arc<str>, cx: &mut App) {
    ImageCache::warm::<CoverImage>(&source(url), cx);
}

pub(super) fn load(url: &Arc<str>, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    ImageCache::use_image::<CoverImage>(&source(url), window, cx).flatten()
}

pub fn image(url: &str) -> gpui_kit::Div {
    super::cover_image(Some(CoverVariant::Emote.source(url)), ObjectFit::Contain, gpui_kit::px(0.))
}

pub(super) fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let format = image::guess_format(bytes).ok()?;
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = reader().into_dimensions().ok()?;
    if width.max(height) > MAX_SOURCE_EDGE || width.min(height) == 0 {
        return None;
    }
    match format {
        ImageFormat::Gif => animated(GifDecoder::new(Cursor::new(bytes)).ok()?),
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if decoder.has_animation() {
                animated(decoder)
            } else {
                Some(super::render_cover(fit(DynamicImage::from_decoder(decoder).ok()?)))
            }
        }
        _ => Some(super::render_cover(fit(reader().decode().ok()?))),
    }
}

fn fit(image: DynamicImage) -> DynamicImage {
    let size = app_core::CoverSize { width: MAX_EDGE, height: MAX_EDGE };
    super::raster::resize(image, size, super::raster::Fit::Inside)
}

fn animated<'a>(decoder: impl AnimationDecoder<'a>) -> Option<Arc<RenderImage>> {
    let mut frames = SmallVec::<[Frame; 1]>::new();
    let mut bytes = 0;
    for frame in decoder.into_frames() {
        let Ok(frame) = frame else {
            frames.truncate(1);
            break;
        };
        let delay = frame.delay();
        let mut rgba = fit(DynamicImage::ImageRgba8(frame.into_buffer())).into_rgba8();
        bytes += rgba.as_raw().len();
        if bytes > MAX_DECODED_BYTES || frames.len() == MAX_FRAMES {
            frames.truncate(1);
            break;
        }
        for pixel in rgba.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        frames.push(Frame::from_parts(rgba, 0, 0, delay));
    }
    (!frames.is_empty()).then(|| Arc::new(RenderImage::new(frames)))
}

pub(super) fn frame_at(image: &RenderImage, elapsed: Duration) -> usize {
    if image.frame_count() <= 1 {
        return 0;
    }
    let delay = |index| Duration::from(image.delay(index)).max(MIN_DELAY).as_micros();
    let cycle: u128 = (0..image.frame_count()).map(delay).sum();
    let mut time = elapsed.as_micros() % cycle;
    for index in 0..image.frame_count() {
        let duration = delay(index);
        if time < duration {
            return index;
        }
        time -= duration;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba, RgbaImage, codecs::gif::GifEncoder};

    fn gif(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes)
            .encode_frames((0..frames).map(|index| {
                Frame::from_parts(
                    RgbaImage::from_pixel(1, 1, Rgba([255, 0, index as u8, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(if index == 0 { 40 } else { 80 }, 1),
                )
            }))
            .unwrap();
        bytes
    }

    #[test]
    fn animated_emotes_preserve_delays_and_use_bgra_pixels() {
        let image = decode(&gif(2)).unwrap();
        assert_eq!(image.frame_count(), 2);
        assert_eq!(image.as_bytes(0).unwrap(), [0, 0, 255, 255]);
        for (ms, frame) in [(0, 0), (39, 0), (40, 1), (119, 1), (120, 0), (280, 1)] {
            assert_eq!(frame_at(&image, Duration::from_millis(ms)), frame);
        }
    }

    #[test]
    fn invalid_images_fall_back_and_oversized_animations_keep_only_the_first_frame() {
        assert!(decode(b"broken").is_none());
        assert_eq!(decode(&gif(MAX_FRAMES + 1)).unwrap().frame_count(), 1);
    }
}
