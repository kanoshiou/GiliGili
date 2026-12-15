use std::{cell::OnceCell, rc::Rc, sync::Arc};

use gpui_kit::{App, AppContext, Bounds, Entity, Global, Pixels, RenderImage, Window};

const MAX_IMAGES: usize = 32;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: usize,
}

impl Global for Budget {}

impl Budget {
    fn reserve(&mut self, bytes: usize) -> bool {
        if self.entries >= MAX_IMAGES || bytes > MAX_BYTES - self.bytes {
            return false;
        }
        self.entries += 1;
        self.bytes += bytes;
        true
    }

    fn release(&mut self, bytes: usize) {
        self.entries -= 1;
        self.bytes -= bytes;
    }
}

pub(super) struct Artwork {
    pub(super) source: String,
    #[cfg(target_os = "macos")]
    family: String,
    pub(super) bounds: Bounds<Pixels>,
    image: Rc<OnceCell<Option<Arc<RenderImage>>>>,
    lease: Option<Entity<gpui::Task<()>>>,
}

pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(super) const MAX_RASTER_SIDE: f32 = 4096.;
pub(super) const MAX_RASTER_PIXELS: f32 = 1_048_576.;
pub(super) const VIP: [u32; 3] = [0xff65ae, 0xca9df5, 0x459fe9];
pub(super) const STANDARD_OUTLINE: f32 = ui_core::preferences::danmaku::Style::STANDARD_OUTLINE;

#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub(super) width: f32,
    pub(super) blur: f32,
    pub(super) halo: bool,
    pub(super) stroke_alpha: f32,
}

impl Edge {
    pub(super) fn new(size: f32, outline: f32, color: u32, gradient: bool) -> Self {
        let [_, r, g, b] = color.to_be_bytes();
        let brightness = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
        let halo = !gradient && brightness < 50_000;
        let (width, blur, stroke_alpha) = if halo {
            ((size * 0.025).clamp(0.6, 0.8), (size * 0.052).clamp(1.5, 2.), 0.55)
        } else {
            let alpha = if !gradient && brightness >= 235_000 {
                0.82
            } else {
                0.65
            };
            ((size * 0.04).clamp(0.75, 1.5), (size * 0.08).clamp(1.5, 3.), alpha)
        };
        let width = width * (outline / STANDARD_OUTLINE);
        Self { width, blur, halo, stroke_alpha }
    }

    pub(super) fn padding(self) -> f32 {
        if self.width == 0. {
            0.
        } else {
            self.width + self.blur * 1.5 + 1.
        }
    }

    pub(super) fn svg(self, bounds: Bounds<Pixels>) -> String {
        if self.width == 0. {
            return String::new();
        }
        let x = bounds.left();
        let y = bounds.top();
        let width = bounds.size.width;
        let height = bounds.size.height;
        let sigma = self.blur * 0.5;
        let (ink, dy, alpha) = if self.halo {
            ("white", 0, 0.45)
        } else {
            ("black", 1, 0.7)
        };
        let thickness = self.width * 2.;
        let spread = if self.halo { thickness } else { self.width };
        let stroke_alpha = self.stroke_alpha;
        format!(
            r##"<filter id="soft" filterUnits="userSpaceOnUse" x="{x}" y="{y}" width="{width}" height="{height}"><feGaussianBlur stdDeviation="{sigma}"/></filter>
            <g filter="url(#soft)" opacity="{alpha}"><use xlink:href="#label" y="{dy}" fill="{ink}" stroke="{ink}" stroke-width="{spread}" stroke-linejoin="round"/></g>
            <use xlink:href="#label" fill="none" stroke="{ink}" stroke-width="{thickness}" stroke-linejoin="round" opacity="{stroke_alpha}"/>"##
        )
    }
}

#[cfg(target_os = "macos")]
pub(super) fn rasterize(
    source: &str,
    family: &str,
    width: u32,
    height: u32,
) -> Option<Arc<RenderImage>> {
    use resvg::{tiny_skia, usvg};

    let mut options = usvg::Options::default();
    let db = options.fontdb_mut();
    const FALLBACK: &str = "Hiragino Sans GB";
    for name in [family, FALLBACK] {
        if let Ok(font) = core_text::font::new_from_name(name, 16.)
            && let Some(path) = font.url().and_then(|url| url.to_path())
            && path.file_name().is_none_or(|file| file != "PingFangUI.ttc")
        {
            let _ = db.load_font_file(path);
            if font.family_name() == FALLBACK {
                break;
            }
        }
    }
    db.set_sans_serif_family(FALLBACK);
    let tree = usvg::Tree::from_str(source, &options).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let transform = tiny_skia::Transform::from_scale(
        width as f32 / tree.size().width(),
        height as f32 / tree.size().height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut buffer = image::RgbaImage::from_raw(width, height, pixmap.take())?;
    if !buffer.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0) {
        return None;
    }
    for pixel in buffer.as_chunks_mut::<4>().0 {
        gpui::swap_rgba_pa_to_bgra(pixel);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

impl Artwork {
    pub(super) fn new(source: String, bounds: Bounds<Pixels>, _family: &str) -> Self {
        Self {
            source,
            bounds,
            #[cfg(target_os = "macos")]
            family: _family.to_owned(),
            image: Rc::default(),
            lease: None,
        }
    }

    pub(super) fn start(&mut self, window: &Window, cx: &mut App) -> bool {
        let scale = window.scale_factor() * gpui::SMOOTH_SVG_SCALE_FACTOR;
        let width = f32::from(self.bounds.size.width) * scale;
        let height = f32::from(self.bounds.size.height) * scale;
        let ratio = (MAX_RASTER_SIDE / width.max(height))
            .min((MAX_RASTER_PIXELS / (width * height)).sqrt())
            .min(1.);
        let width = (width * ratio).floor().max(1.) as i32;
        let height = (height * ratio).floor().max(1.) as i32;
        let bytes = width as usize * height as usize * 4;
        let source = std::mem::take(&mut self.source);
        if !cx.default_global::<Budget>().reserve(bytes) {
            return false;
        }
        let renderer = cx.svg_renderer();
        #[cfg(target_os = "macos")]
        let family = std::mem::take(&mut self.family);
        let image = self.image.clone();
        let view = window.current_view();
        self.lease = Some(cx.new(|cx| {
            let released = image.clone();
            cx.on_release(move |_, cx| {
                cx.global_mut::<Budget>().release(bytes);
                if let Some(image) = released.get().and_then(Clone::clone) {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            })
            .detach();
            let raster = cx.background_spawn(async move {
                #[cfg(target_os = "macos")]
                if let Some(bitmap) = rasterize(&source, &family, width as u32, height as u32) {
                    return Some(bitmap);
                }
                let size = gpui::size(gpui::DevicePixels(width), gpui::DevicePixels(height));
                let svg = renderer.parse_svg(source.as_bytes()).ok()?;
                let image = renderer.render_parsed(&svg, gpui::SvgSize::ExactSize(size)).ok()?;
                image
                    .as_bytes(0)?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[3] != 0)
                    .then_some(image)
            });
            cx.spawn(async move |lease, cx| {
                let bitmap = raster.await;
                let _ = lease.update(cx, |_, cx| {
                    let _ = image.set(bitmap);
                    gpui::App::notify(cx, view);
                });
            })
        }));
        true
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self.image.get(), Some(None))
    }

    pub(super) fn paint(&self, origin: gpui_kit::Point<Pixels>, window: &mut Window) -> bool {
        let Some(Some(image)) = self.image.get() else {
            return false;
        };
        let bounds = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        !bounds.intersects(&window.content_mask().bounds)
            || window
                .paint_image(bounds, bounds, Default::default(), image.clone(), 0, false)
                .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::player::danmaku::vip_color;
    use gpui_kit::{point, px, rgb};

    #[test]
    fn artwork_budget_reuses_only_released_capacity() {
        let mut budget = Budget::default();
        assert!(budget.reserve(MAX_BYTES));
        assert!(!budget.reserve(1));
        budget.release(MAX_BYTES);
        for _ in 0..MAX_IMAGES {
            assert!(budget.reserve(4));
        }
        assert!(!budget.reserve(4));
        budget.release(4);
        assert!(budget.reserve(4));
        assert_eq!(budget.bytes, MAX_IMAGES * 4);
    }

    #[test]
    fn dropping_an_effect_releases_its_pixels_and_atlas_entry() {
        use gpui_kit::{Context, IntoElement, Render, Styled, TestAppContext, TestDispatcher, canvas};

        struct Effect(Option<Rc<std::cell::RefCell<Artwork>>>);
        impl Render for Effect {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let artwork = self.0.clone();
                canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| {
                        if let Some(artwork) = artwork {
                            let mut artwork = artwork.borrow_mut();
                            if artwork.lease.is_none() {
                                assert!(artwork.start(window, cx));
                            }
                            artwork.paint(Default::default(), window);
                        }
                    },
                )
                .size_full()
            }
        }

        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let (effect, cx) = app.add_window_view(|_, _| {
            Effect(Some(Rc::new(std::cell::RefCell::new(Artwork::new(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#.into(),
                Bounds::new(Default::default(), gpui::size(px(8.), px(8.))), "PingFang SC",
            )))))
        });
        cx.run_until_parked();
        let image = cx.update(|window, cx| {
            assert_eq!(cx.global::<Budget>().entries, 1);
            effect.update(cx, |effect, cx| {
                let artwork = effect.0.take().unwrap();
                let image = artwork.borrow().image.get().unwrap().clone().unwrap();
                assert!(window.has_image_atlas_entry(&image));
                cx.notify();
                image
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(cx.global::<Budget>().bytes, 0);
            assert!(!window.has_image_atlas_entry(&image));
            effect.update(cx, |effect, cx| {
                effect.0 = Some(Rc::new(std::cell::RefCell::new(Artwork::new(
                    "<svg".into(),
                    Bounds::new(Default::default(), gpui::size(px(8.), px(8.))),
                    "PingFang SC",
                ))));
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(effect.read(cx).0.as_ref().unwrap().borrow().failed());
        });
    }

    #[test]
    fn outlines_contrast_with_saturated_primaries() {
        assert!(!Edge::new(21., STANDARD_OUTLINE, 0, true).halo);
        for color in [0, 0x142279, 0x0000ff] {
            assert!(Edge::new(21., STANDARD_OUTLINE, color, false).halo);
        }
        for color in [0xffffff, 0xff0000, 0x00ff00, 0xffff00] {
            assert!(!Edge::new(21., STANDARD_OUTLINE, color, false).halo);
        }
    }

    #[test]
    fn edges_scale_with_size_and_respect_disabled_outlines() {
        let small = Edge::new(16., STANDARD_OUTLINE, 0xffffff, false);
        let normal = Edge::new(21., STANDARD_OUTLINE, 0xffffff, false);
        let large = Edge::new(60., STANDARD_OUTLINE, 0xffffff, false);
        assert_eq!((small.width, small.blur), (0.75, 1.5));
        assert_eq!((normal.width, normal.blur), (0.84, 1.68));
        assert_eq!((large.width, large.blur), (1.5, 3.));
        assert_eq!(
            Edge::new(21., STANDARD_OUTLINE * 2., 0xffffff, false).width,
            normal.width * 2.
        );
        let blue = Edge::new(21., STANDARD_OUTLINE, 0x142279, false);
        let rotated = Edge::new(36., STANDARD_OUTLINE, 0x182974, false);
        assert_eq!((blue.width, blue.blur, blue.stroke_alpha), (0.6, 1.5, 0.55));
        assert_eq!(rotated.width, 0.8);
        assert!((rotated.blur - 1.872).abs() < 0.001);
        assert_eq!(normal.stroke_alpha, 0.82);
        assert_eq!(Edge::new(21., STANDARD_OUTLINE, 0xffffff, true).stroke_alpha, 0.65);
        for color in [0, 0xffffff] {
            let off = Edge::new(21., 0., color, false);
            assert_eq!(off.padding(), 0.);
            assert!(off.svg(Bounds::default()).is_empty());
        }
    }

    #[test]
    fn shadow_and_halo_fade_beyond_the_ink() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui_kit::size(px(32.), px(32.)));
        for color in [0x142279, 0xffffff] {
            let edge = Edge::new(21., STANDARD_OUTLINE, color, false);
            let effect = edge.svg(bounds);
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="32" height="32"><defs><rect id="label" x="8" y="8" width="16" height="16"/></defs>{effect}</svg>"#
            );
            let image = renderer.render_single_frame(svg.as_bytes(), 1.).unwrap();
            let bytes = image.as_bytes(0).unwrap();
            let alpha = |x: usize, y: usize| bytes[(y * 64 + x) * 4 + 3];
            assert!(alpha(15, 32) < 255);
            assert!(alpha(15, 32) > alpha(13, 32));
            assert!(alpha(13, 32) > 0);
            if edge.halo {
                assert!((130..=185).contains(&alpha(15, 32)));
                assert!(alpha(13, 32) < 35);
                assert!(alpha(32, 13).abs_diff(alpha(32, 50)) <= 1);
            } else {
                assert!(alpha(15, 32) >= 200);
                assert!(alpha(32, 50) > alpha(32, 13));
            }
        }
    }

    #[test]
    fn native_color_matches_gradient_stops() {
        for (position, color) in [0., 0.5, 1.].into_iter().zip(VIP) {
            assert_eq!(vip_color(position), rgb(color).into());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rotated_text_uses_the_selected_font_and_preserves_color() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><text x="12" y="42" font-size="28" font-family="PingFang SC, sans-serif" transform="rotate(-15 32 32)" fill="#ff0000">字</text></svg>"##;
        let image = rasterize(svg, "PingFang SC", 128, 128).unwrap();
        let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
        assert!(pixels.contains(&[0, 0, 255, 255]));
        assert!(pixels.iter().any(|p| p[3] > 0 && p[3] < 255));
    }

    #[test]
    fn vector_labels_escape_markup() {
        assert_eq!(escape("<&\">"), "&lt;&amp;&quot;&gt;");
    }
}
