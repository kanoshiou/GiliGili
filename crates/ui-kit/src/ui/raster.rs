use std::{io::Cursor, sync::Arc};

use app_core::CoverSize;
use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer, images::CroppedImage};
use gpui_kit::RenderImage;
use image::{
    AnimationDecoder, DynamicImage, Frame, GenericImageView, ImageDecoder, ImageFormat, ImageReader,
    RgbaImage, metadata::Orientation,
};
use smallvec::{SmallVec, smallvec};

const MAX_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    Center,
    Top,
    Inside,
}

pub(crate) struct Decoded {
    pub image: Arc<RenderImage>,
    pub dimensions: (u32, u32),
    pub gif: bool,
    pub has_alpha: bool,
}

pub(crate) struct AnimationLimits {
    pub frames: usize,
    pub bytes: usize,
}

impl AnimationLimits {
    pub(crate) fn decode<'a>(
        &self,
        decoder: impl AnimationDecoder<'a>,
        fit: impl Fn(DynamicImage) -> DynamicImage,
    ) -> Option<Arc<RenderImage>> {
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
            if bytes > self.bytes || frames.len() == self.frames {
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
}

#[derive(Clone, Copy)]
struct Region {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    output: (u32, u32),
}

impl Region {
    fn new((width, height): (u32, u32), size: CoverSize, fit: Fit) -> Self {
        let w = u32::from(size.width.get());
        let h = u32::from(size.height.get());
        let sx = f64::from(w) / f64::from(width);
        let sy = f64::from(h) / f64::from(height);
        if fit == Fit::Inside {
            let scale = sx.min(sy).min(1.);
            let edge = |n| (f64::from(n) * scale).round().max(1.) as u32;
            return Self {
                left: 0,
                top: 0,
                width,
                height,
                output: (edge(width), edge(height)),
            };
        }
        let scale = sx.max(sy);
        let cw = ((f64::from(w) / scale).round() as u32).clamp(1, width);
        let ch = ((f64::from(h) / scale).round() as u32).clamp(1, height);
        Self {
            left: (width - cw) / 2,
            top: if fit == Fit::Top { 0 } else { (height - ch) / 2 },
            width: cw,
            height: ch,
            output: (w.min(cw), h.min(ch)),
        }
    }
}

pub(crate) fn decode(
    bytes: &[u8],
    layout: impl FnOnce((u32, u32)) -> (CoverSize, Fit),
) -> Option<Decoded> {
    let format = image::guess_format(bytes).ok()?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let dimensions = match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    };
    let (size, fit) = layout(dimensions);
    let region = Region::new(dimensions, size, fit);
    if format == ImageFormat::WebP
        && orientation == Orientation::NoTransforms
        && let Some(pixels) = webp_bgra(bytes, region)
    {
        return Some(Decoded {
            image: render_bgra(pixels),
            dimensions,
            gif: false,
            has_alpha: true,
        });
    }
    let reduced = if format == ImageFormat::Jpeg {
        scaled_jpeg(bytes, (w, h), region)
    } else {
        None
    };
    let mut picture = match reduced {
        Some(picture) => picture,
        None => DynamicImage::from_decoder(decoder).ok()?,
    };
    picture.apply_orientation(orientation);
    let has_alpha = picture.color().has_alpha();
    let image = render_cover(resize(picture, size, fit));
    Some(Decoded {
        image,
        dimensions,
        gif: format == ImageFormat::Gif,
        has_alpha,
    })
}

fn scaled_jpeg(bytes: &[u8], (w, h): (u32, u32), region: Region) -> Option<DynamicImage> {
    let scale = (f64::from(region.output.0) / f64::from(region.width))
        .max(f64::from(region.output.1) / f64::from(region.height));
    if scale > 0.5 {
        return None;
    }
    let edge = (f64::from(w.max(h)) * scale).ceil() as u16;
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size((MAX_PIXELS * 4) as usize);
    let (width, height) = decoder.scale(edge, edge).ok()?;
    let (width, height) = (u32::from(width), u32::from(height));
    match decoder.info()?.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => Some(DynamicImage::ImageRgb8(image::RgbImage::from_raw(
            width,
            height,
            decoder.decode().ok()?,
        )?)),
        jpeg_decoder::PixelFormat::L8 => Some(DynamicImage::ImageLuma8(image::GrayImage::from_raw(
            width,
            height,
            decoder.decode().ok()?,
        )?)),
        _ => None,
    }
}

fn webp_bgra(bytes: &[u8], region: Region) -> Option<RgbaImage> {
    use libwebp_sys::{
        VP8StatusCode::VP8_STATUS_OK, WEBP_CSP_MODE::MODE_BGRA, WebPDecode, WebPDecoderConfig,
        WebPFreeDecBuffer, WebPGetFeatures, WebPRGBABuffer,
    };
    let mut config = WebPDecoderConfig::new().ok()?;
    if unsafe { WebPGetFeatures(bytes.as_ptr(), bytes.len(), &mut config.input) } != VP8_STATUS_OK
        || config.input.has_animation != 0
    {
        return None;
    }
    let (width, height) = region.output;
    let options = &mut config.options;
    options.use_cropping = 1;
    options.crop_left = region.left as i32;
    options.crop_top = region.top as i32;
    options.crop_width = region.width as i32;
    options.crop_height = region.height as i32;
    options.use_scaling = i32::from((width, height) != (region.width, region.height));
    options.scaled_width = width as i32;
    options.scaled_height = height as i32;
    let mut pixels = RgbaImage::new(width, height);
    config.output.colorspace = MODE_BGRA;
    config.output.is_external_memory = 1;
    config.output.u.RGBA = WebPRGBABuffer {
        rgba: pixels.as_mut_ptr(),
        stride: (width * 4) as i32,
        size: pixels.len(),
    };
    let status = unsafe { WebPDecode(bytes.as_ptr(), bytes.len(), &mut config) };
    unsafe { WebPFreeDecBuffer(&mut config.output) };
    (status == VP8_STATUS_OK).then_some(pixels)
}

pub(crate) fn resize(image: DynamicImage, size: CoverSize, fit: Fit) -> DynamicImage {
    let region = Region::new(image.dimensions(), size, fit);
    let (width, height) = region.output;
    if image.dimensions() == region.output {
        return image;
    }
    if let Ok(view) = CroppedImage::new(&image, region.left, region.top, region.width, region.height) {
        let mut output = DynamicImage::new(width, height, image.color());
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Hamming));
        if Resizer::new().resize(&view, &mut output, &options).is_ok() {
            return output;
        }
    }
    image
        .crop_imm(region.left, region.top, region.width, region.height)
        .resize_exact(width, height, image::imageops::FilterType::Triangle)
}

pub(super) fn reduce_bgra(bytes: &[u8], width: u32, height: u32, w: u32, h: u32) -> Option<RgbaImage> {
    resize_bgra(bytes, (width, height), (w, h), FilterType::Box, true)
}

pub(super) fn resize_bgra(
    bytes: &[u8],
    (width, height): (u32, u32),
    (w, h): (u32, u32),
    filter: FilterType,
    has_alpha: bool,
) -> Option<RgbaImage> {
    use fast_image_resize::{PixelType, images::ImageRef};
    let source = ImageRef::new(width, height, bytes, PixelType::U8x4).ok()?;
    let mut output = RgbaImage::new(w, h);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(filter))
        .use_alpha(has_alpha);
    Resizer::new().resize(&source, &mut output, &options).ok()?;
    Some(output)
}

pub fn render_cover(picture: DynamicImage) -> Arc<RenderImage> {
    let pixels = match picture {
        DynamicImage::ImageRgb8(rgb) => {
            let mut pixels = RgbaImage::new(rgb.width(), rgb.height());
            for (dst, &[r, g, b]) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(rgb.as_chunks::<3>().0)
            {
                *dst = [b, g, r, 255];
            }
            pixels
        }
        other => {
            let mut pixels = other.into_rgba8();
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            pixels
        }
    };
    render_bgra(pixels)
}

pub(super) fn render_bgra(pixels: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(smallvec![image::Frame::new(pixels)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::cover_size;
    use gpui_kit::px;
    use image::Rgba;

    fn encoded(pixels: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn webp_decodes_only_the_target_region_in_bgra_order() {
        let pixels = RgbaImage::from_fn(64, 128, |_, y| {
            if y < 64 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            }
        });
        let bytes = encoded(&pixels.into(), ImageFormat::WebP);
        let size = cover_size(px(16.), px(16.), 1.);
        let region = Region::new((64, 128), size, Fit::Top);
        let pixels = webp_bgra(&bytes, region).unwrap();
        assert_eq!(pixels.dimensions(), (16, 16));
        assert!(pixels.pixels().all(|pixel| pixel.0 == [0, 0, 255, 255]));
        assert!(webp_bgra(&bytes[..16], region).is_none());
        let decoded = decode(&bytes, |_| (size, Fit::Inside)).unwrap();
        assert_eq!(decoded.dimensions, (64, 128));
        assert_eq!(decoded.image.as_bytes(0).unwrap().len(), 8 * 16 * 4);
    }

    #[test]
    fn large_jpeg_uses_reduced_idct_before_square_crop() {
        let bytes = encoded(&DynamicImage::new_rgb8(1024, 512), ImageFormat::Jpeg);
        let size = cover_size(px(96.), px(96.), 1.);
        let region = Region::new((1024, 512), size, Fit::Center);
        let reduced = scaled_jpeg(&bytes, (1024, 512), region).unwrap();
        assert_eq!(reduced.dimensions(), (256, 128));
        assert_eq!(
            decode(&bytes, |_| (size, Fit::Center))
                .unwrap()
                .image
                .as_bytes(0)
                .unwrap()
                .len(),
            size.rgba_bytes()
        );
    }

    #[test]
    fn rgb_conversion_and_opaque_resizing_preserve_bgra_pixels() {
        let pixels = image::RgbImage::from_fn(31, 17, |x, y| image::Rgb([x as u8, y as u8, 231]));
        let bytes = encoded(&pixels.into(), ImageFormat::Png);
        let decoded = decode(&bytes, |_| (cover_size(px(31.), px(17.), 1.), Fit::Inside)).unwrap();
        assert!(!decoded.has_alpha);
        let bytes = decoded.image.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 31 * 17 * 4);
        assert_eq!(&bytes[bytes.len() - 4..], &[231, 16, 30, 255]);
        let resize = |alpha| resize_bgra(bytes, (31, 17), (11, 6), FilterType::Box, alpha).unwrap();
        assert_eq!(resize(true), resize(false));
    }

    #[test]
    fn transparent_rgb_does_not_bleed_into_visible_edges() {
        let pixels = RgbaImage::from_fn(64, 64, |x, _| {
            if x % 2 == 0 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 255, 0, 0])
            }
        });
        let size = cover_size(px(16.), px(16.), 1.);
        let bytes = encoded(&pixels.clone().into(), ImageFormat::Png);
        assert!(decode(&bytes, |_| (size, Fit::Inside)).unwrap().has_alpha);
        let resized = resize(pixels.into(), size, Fit::Inside);
        let pixel = resized.get_pixel(8, 8).0;
        assert!(pixel[0] >= 250 && pixel[1] <= 1 && (120..=135).contains(&pixel[3]));
    }

    #[test]
    fn return_previews_average_fine_stripes() {
        let pixels = RgbaImage::from_fn(384, 216, |x, _| {
            Rgba(if x % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })
        });
        let reduced = reduce_bgra(&pixels, 384, 216, 192, 108).unwrap();
        assert!(reduced.pixels().all(|p| (127..=128).contains(&p[0]) && p[3] == 255));
    }
}
