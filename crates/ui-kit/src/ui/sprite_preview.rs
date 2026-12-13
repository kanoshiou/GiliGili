use std::{io::Cursor, sync::Arc};

use app_core::timeline::{SpriteFrame, SpriteGrid, Storyboard};
use gpui_kit::{
    App, Bounds, Context, Corners, Div, Pixels, RenderImage, Task, canvas, div, point, prelude::*, px,
    size,
};
use image::{ImageReader, Limits, imageops::FilterType};
use url::Url;

pub struct SpritePreview {
    storyboard: Storyboard,
    sheet: Option<Sheet>,
    request: Option<Task<()>>,
    position: f64,
}

struct Sheet {
    url: Url,
    image: Option<Arc<RenderImage>>,
}

impl SpritePreview {
    pub fn new(storyboard: Storyboard) -> Self {
        Self {
            storyboard,
            sheet: None,
            request: None,
            position: 0.,
        }
    }

    pub fn release(self, cx: &mut App) {
        if let Some(image) = self.sheet.and_then(|sheet| sheet.image) {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    pub fn seek<T: 'static>(
        &mut self,
        seconds: f64,
        cx: &mut Context<T>,
        access: fn(&mut T) -> Option<&mut Self>,
    ) {
        self.position = seconds;
        let Some(frame) = self.storyboard.frame_at(seconds) else {
            return;
        };
        if self.request.is_some() || self.sheet.as_ref().is_some_and(|sheet| &sheet.url == frame.sheet) {
            return;
        }
        let url = frame.sheet.clone();
        let grid = self.storyboard.grid();
        let api = ui_core::services::application(cx);
        self.request = Some(cx.spawn(async move |view, cx| {
            let sheet = cx
                .background_executor()
                .spawn(async move {
                    let image = api
                        .timeline()
                        .sprite_image(&url)
                        .ok()
                        .and_then(|bytes| decode_sheet(bytes, grid));
                    Sheet { url, image }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                let Some(preview) = access(view) else { return };
                preview.request.take();
                if let Some(image) = preview.sheet.replace(sheet).and_then(|sheet| sheet.image) {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
                preview.seek(preview.position, cx, access);
                cx.notify();
            });
        }));
    }

    pub fn picture(&self, seconds: f64, height: Option<Pixels>) -> Option<Div> {
        let frame = self.storyboard.frame_at(seconds)?;
        let sheet = self.sheet.as_ref().filter(|sheet| &sheet.url == frame.sheet)?;
        let grid = self.storyboard.grid();
        let natural = px((160. * grid.height as f32 / grid.width as f32).min(100.));
        Some(div().w_full().h(height.unwrap_or(natural)).child(sprite(
            frame,
            grid,
            sheet.image.clone()?,
        )))
    }
}

fn sprite(
    frame: SpriteFrame<'_>,
    grid: SpriteGrid,
    image: Arc<RenderImage>,
) -> impl IntoElement + use<> {
    let (column, row) = (frame.column, frame.row);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let bounds = gpui_kit::ObjectFit::Contain
                .get_bounds(bounds, size(grid.width.into(), grid.height.into()));
            let width = bounds.size.width;
            let height = bounds.size.height;
            let sheet = Bounds::new(
                point(bounds.left() - width * column as f32, bounds.top() - height * row as f32),
                size(width * grid.columns as f32, height * grid.rows as f32),
            );
            let _ = window.paint_image(bounds, sheet, Corners::default(), image, 0, false);
        },
    )
    .size_full()
}

fn decode_sheet(bytes: Arc<[u8]>, grid: SpriteGrid) -> Option<Arc<RenderImage>> {
    let width = grid.columns * grid.width;
    let height = grid.rows * grid.height;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if image.width() != width || image.height() != height {
        return None;
    }

    let scale = 1_f32.min(160. / grid.width as f32).min(100. / grid.height as f32);
    let width = ((grid.width as f32 * scale).round() as u32).max(1) * grid.columns;
    let height = ((grid.height as f32 * scale).round() as u32).max(1) * grid.rows;
    let picture = if (width, height) == (image.width(), image.height()) {
        image
    } else {
        image.resize_exact(width, height, FilterType::Triangle)
    };
    Some(super::render_cover(picture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_sheet_must_match_grid_and_preserve_tile_colors() {
        let mut data = Cursor::new(Vec::new());
        let pixels = image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        pixels.write_to(&mut data, image::ImageFormat::Png).unwrap();
        let grid = SpriteGrid { columns: 2, rows: 1, width: 1, height: 1 };
        let bytes: Arc<[u8]> = data.into_inner().into();
        assert!(decode_sheet(bytes.clone(), SpriteGrid { columns: 3, ..grid }).is_none());
        let sheet = decode_sheet(bytes, grid).unwrap();
        assert_eq!(sheet.as_bytes(0).unwrap(), &[0, 0, 255, 255, 255, 0, 0, 255]);
    }
}
