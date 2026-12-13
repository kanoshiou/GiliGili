use std::sync::Arc;

use app_core::{CoverSize, comments::Picture};
use gpui_kit::{
    App, Asset, AvailableSpace, CursorStyle, ObjectFit, Rems, RenderImage, RenderOnce, Window, canvas,
    div, prelude::*, px, rgb, rgba,
};

use crate::ui::raster::{self, Fit as Crop, Decoded as Preview};

use crate::{
    gallery::{OpenLightbox, PicturePresentation},
    ui::{
        BASE_REM_SIZE, Palette, cover_size,
        image_cache::{ImageCache, ImageKey, PageImage},
        rem,
    },
};

const THUMBNAIL_RADIUS: Rems = rem(8.);

#[derive(IntoElement)]
pub struct Thumbnail {
    pub pictures: Arc<[Picture]>,
    pub index: usize,
}

pub fn open(pictures: Arc<[Picture]>, index: usize, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(OpenLightbox {
            pictures,
            index,
            presentation: PicturePresentation::Overlay,
        }),
        cx,
    );
}

pub(crate) struct ThumbnailAsset;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ThumbnailSource {
    url: Arc<str>,
    target: ThumbnailTarget,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ThumbnailTarget {
    Grid(CoverSize),
    Single { dimensions: Option<(u32, u32)>, scale_bits: u32 },
}

impl PageImage for ThumbnailAsset {
    fn key(source: &ThumbnailSource) -> ImageKey {
        ImageKey::Thumbnail(source.clone())
    }

    fn image(output: &Option<Arc<Preview>>) -> Option<&Arc<RenderImage>> {
        output.as_ref().map(|preview| &preview.image)
    }
}

impl Asset for ThumbnailAsset {
    type Source = ThumbnailSource;
    type Output = Option<Arc<Preview>>;

    fn load(
        source: ThumbnailSource,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let app = ui_core::services::application(cx);
        async move {
            let catalog = app.catalog();
            let decode = |bytes: Arc<[u8]>, longest_edge: Option<u32>| {
                let dimensions = |raw| longest_edge.map_or(raw, |edge| scaled_dimensions(raw, edge));
                let mut preview = raster::decode(&bytes, |raw| match source.target {
                    ThumbnailTarget::Grid(size) => (size, Crop::Center),
                    ThumbnailTarget::Single { scale_bits, .. } => {
                        let (width, height, crop) = thumbnail_layout(true, Some(dimensions(raw)));
                        (cover_size(px(width), px(height), f32::from_bits(scale_bits)), crop)
                    }
                })?;
                preview.dimensions = dimensions(preview.dimensions);
                Some(Arc::new(preview))
            };
            let derivative = match source.target {
                ThumbnailTarget::Grid(size) => {
                    let url = app_core::original_image_url(&source.url)?;
                    catalog
                        .sized_cover(url.as_str(), size)
                        .ok()
                        .and_then(|bytes| decode(bytes, None))
                }
                ThumbnailTarget::Single { dimensions, scale_bits } => {
                    dimensions.and_then(|dimensions| {
                        let width = single_request_width(dimensions, f32::from_bits(scale_bits));
                        let bytes = catalog.width_cover(&source.url, width).ok()?;
                        decode(bytes, Some(dimensions.0.max(dimensions.1)))
                    })
                }
            };
            derivative.or_else(|| decode(catalog.original_cover(&source.url).ok()?, None))
        }
    }
}

fn single_request_width((width, height): (u32, u32), scale: f32) -> std::num::NonZeroU16 {
    const MAX_DERIVATIVE_WIDTH: f32 = 2048.;
    let (upright_width, _, _) = thumbnail_layout(true, Some((width, height)));
    let (turned_width, _, _) = thumbnail_layout(true, Some((height, width)));
    let turned_raw_width = turned_width * width as f32 / height as f32;
    let upright_raw_width = upright_width * height as f32 / width as f32;
    let width = upright_width
        .max(turned_width)
        .max(turned_raw_width)
        .max(upright_raw_width);
    let physical = (width * scale).ceil().min(MAX_DERIVATIVE_WIDTH) as u16;
    std::num::NonZeroU16::new(physical).unwrap_or(std::num::NonZeroU16::MIN)
}

fn scaled_dimensions((width, height): (u32, u32), longest_edge: u32) -> (u32, u32) {
    let scale = f64::from(longest_edge) / f64::from(width.max(height));
    let resize = |edge| (f64::from(edge) * scale).round().max(1.) as u32;
    (resize(width), resize(height))
}

fn thumbnail_layout(single: bool, dimensions: Option<(u32, u32)>) -> (f32, f32, Crop) {
    let Some((width, height)) = dimensions.filter(|_| single) else {
        return (96., 96., Crop::Center);
    };
    let ratio = height as f32 / width as f32;
    if ratio > 2.2 {
        (140., 220., Crop::Top)
    } else if ratio < 64. / 240. {
        (240., 64., Crop::Center)
    } else {
        let largest_width = 240_f32.min(220. / ratio);
        let smallest_width = 64_f32.max(64. / ratio).min(largest_width);
        let width = (width as f32).clamp(smallest_width, largest_width);
        (width, width * ratio, Crop::Center)
    }
}

impl RenderOnce for Thumbnail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let picture = &self.pictures[self.index];
        let single = self.pictures.len() == 1;
        let rem_size = window.rem_size();
        let radius = THUMBNAIL_RADIUS.to_pixels(rem_size);
        let raster_scale = window.scale_factor() * (rem_size / BASE_REM_SIZE);
        let dimensions =
            (picture.width > 0 && picture.height > 0).then_some((picture.width, picture.height));
        let url: Arc<str> = picture.url.as_str().into();
        let single_source = single.then(|| ThumbnailSource {
            url: url.clone(),
            target: ThumbnailTarget::Single { dimensions, scale_bits: raster_scale.to_bits() },
        });
        let dimensions = single_source
            .as_ref()
            .and_then(|source| cx.peek_asset::<ThumbnailAsset>(source).flatten())
            .map(|preview| preview.dimensions)
            .or(dimensions);
        let (width, height, crop) = thumbnail_layout(single, dimensions);
        let tall = crop == Crop::Top;
        let gif_url = app_core::image_url(&picture.url).is_some_and(|url| {
            url.path()
                .split('@')
                .next()
                .is_some_and(|path| path.to_ascii_lowercase().ends_with(".gif"))
        });
        div()
            .id(("picture", self.index))
            .relative()
            .w(rem(width))
            .h(rem(height))
            .max_w_full()
            .flex_none()
            .rounded(THUMBNAIL_RADIUS)
            .overflow_hidden()
            .cursor(CursorStyle::ZoomIn)
            .group("comment-picture")
            .role(gpui_kit::accesskit::Role::Button)
            .aria_label(format!("查看第 {} 张图片", self.index + 1))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let source = single_source.unwrap_or_else(|| {
                            let size =
                                cover_size(bounds.size.width, bounds.size.height, window.scale_factor());
                            ThumbnailSource { url, target: ThumbnailTarget::Grid(size) }
                        });
                        if !ImageCache::visible::<ThumbnailAsset>(&source, bounds, window, cx) {
                            return (None, None);
                        }
                        let preview =
                            ImageCache::use_image::<ThumbnailAsset>(&source, window, cx).flatten();
                        let label = if gif_url || preview.as_ref().is_some_and(|preview| preview.gif) {
                            Some("GIF")
                        } else if tall {
                            Some("长图")
                        } else {
                            None
                        };
                        let badge = label.map(|label| {
                            let mut element = div()
                                .relative()
                                .size_full()
                                .child(
                                    div()
                                        .absolute()
                                        .right_1()
                                        .bottom_1()
                                        .rounded(rem(4.))
                                        .bg(rgba(0x0a0c10a6))
                                        .px_1()
                                        .text_xs()
                                        .text_color(rgb(Palette::DARK.ink))
                                        .child(label),
                                )
                                .into_any_element();
                            element.prepaint_as_root(
                                bounds.origin,
                                bounds.size.map(AvailableSpace::Definite),
                                window,
                                cx,
                            );
                            element
                        });
                        (preview, badge)
                    },
                    move |bounds, (preview, badge), window, cx| {
                        if let Some(preview) = preview {
                            let mut image_bounds =
                                ObjectFit::Cover.get_bounds(bounds, preview.image.size(0));
                            if tall {
                                image_bounds.origin.y = bounds.origin.y;
                            }
                            let _ = window.paint_image(
                                bounds,
                                image_bounds,
                                radius.into(),
                                preview.image.clone(),
                                0,
                                false,
                            );
                        }
                        if let Some(mut badge) = badge {
                            badge.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(THUMBNAIL_RADIUS)
                    .border_1()
                    .border_color(rgba(0xffffff1a))
                    .group_hover("comment-picture", |style| style.bg(rgba(0xffffff16))),
            )
            .on_click(move |_, window, cx| {
                open(self.pictures.clone(), self.index, window, cx);
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{
        DynamicImage, GenericImageView, ImageEncoder as _, Rgba, RgbaImage, codecs::jpeg::JpegEncoder,
    };

    #[test]
    fn exif_rotated_single_thumbnail_uses_oriented_long_image_geometry() {
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new(&mut jpeg);
        encoder
            .set_exif_metadata(vec![
                73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
            ])
            .unwrap();
        encoder.encode_image(&DynamicImage::new_rgb8(56, 14)).unwrap();

        let image = raster::decode(&jpeg, |_| (cover_size(px(14.), px(56.), 1.), Crop::Center)).unwrap();
        assert_eq!(image.dimensions, (14, 56));
        let dimensions = scaled_dimensions(image.dimensions, 4000);
        assert_eq!(dimensions, (1000, 4000));
        let (width, height, crop) = thumbnail_layout(true, Some(dimensions));
        assert_eq!((width, height), (140., 220.));
        assert!(matches!(crop, Crop::Top));
        assert_eq!(single_request_width((4000, 1000), 1.).get(), 560);
    }

    #[test]
    fn tall_preview_keeps_top_pixels_and_only_stores_the_visible_extent() {
        let image = RgbaImage::from_fn(6, 18, |_, y| {
            Rgba(if y < 6 { [255, 0, 0, 255] } else { [0, 0, 255, 255] })
        });
        let size = cover_size(px(3.), px(3.), 1.);
        let tall = raster::resize(image.clone().into(), size, Crop::Top);
        let centered = raster::resize(image.into(), size, Crop::Center);
        assert_eq!(tall.dimensions(), (3, 3));
        assert_eq!(centered.dimensions(), (3, 3));
        assert_eq!(tall.get_pixel(0, 0), Rgba([255, 0, 0, 255]));
        assert_eq!(centered.get_pixel(0, 0), Rgba([0, 0, 255, 255]));
    }
}
