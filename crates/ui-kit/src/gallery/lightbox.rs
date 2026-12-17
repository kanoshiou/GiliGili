mod camera;

use ui_core::network::{Priority, ReadExecutor};
use std::{io::Cursor, sync::Arc};

use app_core::{SITE, comments::Picture, image_url};
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Div, Entity, FocusHandle, Image, ImageFormat,
    KeyDownEvent, MouseButton, ObjectFit, Pixels, Point, RenderImage, Size, Task, Window, WindowBounds,
    WindowDecorations, WindowOptions,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, TitleBar,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
    },
    div, img, point,
    prelude::*,
    px, rgb, rgba, size,
};
use media_core::{
    playback::{Command, Mode, Phase, PictureFit, Player, Status, SuperResolution},
    source::{Media, MediaCandidate, Source},
};
use smallvec::SmallVec;

use ui_core::{playback::FrameOutput, preferences::media::MediaPrefs};

use crate::ui::{
    self, Palette,
    player::frame::{VideoFrame, render_frame},
};

use super::{
    CloseGallery,
    export::{Save, SaveStatus, filename},
};

use camera::{Camera, fit, tall};

const KEY_CONTEXT: &str = "CommentLightbox";
const NATIVE_BAR_HEIGHT: Pixels = px(38.);

gpui_kit::actions!(comment_lightbox, [ClosePhoto, CopyPhoto, SavePhoto, PreviousPhoto, NextPhoto]);

pub fn bind_keys(cx: &mut App) {
    use gpui_kit::{KeyBinding, NoAction};

    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", ClosePhoto, context),
        KeyBinding::new("space", ClosePhoto, context),
        KeyBinding::new("cmd-w", ClosePhoto, context),
        KeyBinding::new("ctrl-w", ClosePhoto, context),
        KeyBinding::new("left", PreviousPhoto, context),
        KeyBinding::new("right", NextPhoto, context),
        KeyBinding::new("cmd-c", CopyPhoto, context),
        KeyBinding::new("ctrl-c", CopyPhoto, context),
        KeyBinding::new("cmd-s", SavePhoto, context),
        KeyBinding::new("ctrl-s", SavePhoto, context),
        KeyBinding::new("tab", NoAction, context),
        KeyBinding::new("shift-tab", NoAction, context),
    ]);
}

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct OpenLightbox {
    pub pictures: Arc<[Picture]>,
    pub index: usize,
    pub presentation: PicturePresentation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PicturePresentation {
    Overlay,
    Window,
}

impl OpenLightbox {
    pub fn open(self, window: &mut Window, cx: &mut App) {
        window.dispatch_action(Box::new(self), cx);
    }
}

#[derive(Clone)]
pub(super) struct Photo {
    pub(super) original: Arc<Image>,
    pub(super) pixels: Arc<RenderImage>,
}

impl Photo {
    pub(super) fn clipboard_image(self) -> Option<Arc<Image>> {
        if self.original.format() == ImageFormat::Png {
            return Some(self.original);
        }
        let extent = self.pixels.size(0);
        let mut pixels = self.pixels.as_bytes(0)?.to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(extent.width.into(), extent.height.into(), pixels)?;
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())))
    }
}

struct Motion {
    player: Box<dyn Player>,
    frame: Entity<VideoFrame>,
    status: Status,
    _updates: Task<()>,
}

pub(super) enum Load {
    Loading { _task: Task<()> },
    Ready(Photo),
    Failed(String),
}

fn native_size(image: &RenderImage, window: &Window) -> Size<Pixels> {
    image
        .size(0)
        .map(|dimension| px(u32::from(dimension) as f32 / window.scale_factor()))
}

pub struct Lightbox {
    pictures: Arc<[Picture]>,
    index: usize,
    load: Load,
    rotated: Option<Arc<RenderImage>>,
    rotation: Option<Task<()>>,
    camera: Camera,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    native: bool,
    opening_window: bool,
    saving: SaveStatus,
    copying: Option<Task<()>>,
    copied: Option<Entity<ui::feedback::Feedback>>,
    notice: Option<String>,
    motion: Option<Result<Motion, String>>,
}

impl Load {
    pub(super) fn start<T: 'static>(
        url: String,
        cx: &mut Context<T>,
        finish: impl FnOnce(&mut T, Self) + 'static,
    ) -> Self {
        let app = ui_core::services::application(cx);
        let svg = cx.svg_renderer();
        let fetch = cx.background_executor().spawn_read(Priority::Interactive, async move {
            let bytes = app.catalog().original_cover(&url).map_err(|error| error.to_string())?;
            let format = image::guess_format(&bytes)
                .ok()
                .and_then(|format| ImageFormat::from_mime_type(format.to_mime_type()))
                .ok_or("图片格式不受支持。")?;
            let original = Arc::new(Image::from_bytes(format, bytes.to_vec()));
            let pixels = original.to_image_data(svg).map_err(|error| error.to_string())?;
            Ok::<_, String>(Photo { original, pixels })
        });
        let task = cx.spawn(async move |view, cx| {
            let result = fetch.await;
            let _ = view.update(cx, |view, cx| {
                finish(
                    view,
                    match result {
                        Ok(photo) => Load::Ready(photo),
                        Err(error) => Load::Failed(error),
                    },
                );
                cx.notify();
            });
        });
        Load::Loading { _task: task }
    }

    pub(super) fn photo(&self) -> Option<&Photo> {
        match self {
            Self::Ready(photo) => Some(photo),
            _ => None,
        }
    }
}

impl Lightbox {
    pub fn new(open: OpenLightbox, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_image(open, None, window, cx)
    }

    fn with_image(
        open: OpenLightbox,
        initial: Option<(Photo, Option<Arc<RenderImage>>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let native = open.presentation == PicturePresentation::Window;
        let previous_focus = (!native).then(|| window.focused(cx)).flatten();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (load, rotated) = match initial {
            Some((photo, rotated)) => (Load::Ready(photo), rotated),
            None => (
                Load::start(open.pictures[open.index].url.clone(), cx, |view, load| view.load = load),
                None,
            ),
        };
        Self {
            pictures: open.pictures,
            index: open.index,
            load,
            rotated,
            rotation: None,
            camera: Camera::default(),
            focus,
            previous_focus,
            native,
            opening_window: false,
            saving: SaveStatus::Ready,
            copying: None,
            copied: None,
            notice: None,
            motion: None,
        }
    }

    pub(super) fn inspect(
        url: String,
        photo: Photo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let size = photo.pixels.size(0).map(u32::from);
        let open = OpenLightbox {
            pictures: [Picture {
                url,
                width: size.width,
                height: size.height,
                motion: None,
            }]
            .into(),
            index: 0,
            presentation: PicturePresentation::Overlay,
        };
        let mut view = Self::with_image(open, Some((photo, None)), window, cx);
        view.camera.scale = Some(1.);
        view
    }

    pub fn close(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.stop_motion(cx);
        self.release_images(window.as_deref(), cx);
        if let (Some(window), Some(previous)) = (window, self.previous_focus.take()) {
            previous.focus(window, cx);
        }
    }

    fn release_images(&mut self, window: Option<&Window>, cx: &mut Context<Self>) {
        let original = self.photo().map(|photo| photo.pixels.clone());
        for image in original.into_iter().chain(self.rotated.take()) {
            if let Some(window) = window {
                window.defer(cx, |window, _| {
                    _ = window.drop_image(image);
                });
            } else {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        }
    }

    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        if self.native {
            window.remove_window();
        } else {
            window.dispatch_action(Box::new(CloseGallery), cx);
        }
    }

    fn photo(&self) -> Option<&Photo> {
        self.load.photo()
    }

    fn image(&self) -> Option<&Arc<RenderImage>> {
        self.rotated
            .as_ref()
            .or_else(|| self.photo().map(|photo| &photo.pixels))
    }

    fn stop_motion(&mut self, cx: &mut Context<Self>) {
        if let Some(Ok(motion)) = self.motion.take()
            && let Some(image) = motion.frame.read(cx).current.clone()
        {
            cx.defer(move |cx| cx.drop_image(image.image, None));
        }
    }

    fn start_motion(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(url) = self.pictures[self.index].motion.clone() else {
            return;
        };
        let source = Source::Online(Media {
            candidates: vec![MediaCandidate { url: url.into(), audio: None }],
            referer: SITE.into(),
        });
        let mut output = MediaPrefs::default().output(false, SuperResolution::Off);
        output.volume.level = 0;
        let options = media_core::playback::Options {
            start: Default::default(),
            mode: Mode::Video,
            video: Default::default(),
            output,
            target: window.video_target(),
            startup_trace: None,
        };
        let backend = ui_core::services::playback_backend(cx);
        self.motion = Some(
            backend
                .start(
                    source,
                    "Live Photo".into(),
                    options,
                    ui_core::services::application(cx).catalog().user_agent(),
                )
                .map(|(player, mut updates)| Motion {
                    player,
                    frame: cx.new(|_| VideoFrame::default()),
                    status: Default::default(),
                    _updates: cx.spawn_in(window, async move |entity, cx| {
                        while let Some(update) = updates.next().await {
                            if entity
                                .update_in(cx, |view, window, cx| {
                                    let Some(Ok(motion)) = &mut view.motion else {
                                        return;
                                    };
                                    if let Some(image) = update.frame {
                                        motion.frame.update(cx, |frame, cx| {
                                            frame.replace(Some(image), window, cx);
                                        });
                                    }
                                    if let Some(status) = update.status {
                                        motion.status = status;
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }),
                })
                .map_err(|error| error.to_string()),
        );
    }

    fn turn(&mut self, amount: isize, window: &Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .index
            .checked_add_signed(amount)
            .filter(|&index| index < self.pictures.len())
        {
            self.release_images(Some(window), cx);
            self.stop_motion(cx);
            self.index = index;
            self.copied = None;
            self.rotation = None;
            self.camera = Camera::default();
            self.notice = None;
            self.load = Load::start(self.pictures[index].url.clone(), cx, |view, load| view.load = load);
            cx.notify();
        }
    }

    fn zoom(
        &mut self,
        factor: f32,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.motion.is_none()
            && let Some(image) = self.image()
        {
            let native = native_size(image, window);
            let viewport = window.viewport_size();
            let scale = self.camera.scale.unwrap_or_else(|| fit(native, viewport));
            let anchor = anchor.unwrap_or(point(viewport.width / 2., viewport.height / 2.));
            self.camera
                .zoom(native, viewport, anchor, (scale * factor).clamp(0.1, 8.));
            cx.notify();
        }
    }

    fn toggle_size(&mut self, anchor: Option<Point<Pixels>>, window: &Window, cx: &mut Context<Self>) {
        if self.motion.is_some() {
            return;
        }
        if self.camera.scale.is_some() {
            self.camera = Camera::default();
        } else if let Some(image) = self.image() {
            let viewport = window.viewport_size();
            let anchor = anchor.unwrap_or(point(viewport.width / 2., viewport.height / 2.));
            self.camera.zoom(native_size(image, window), viewport, anchor, 1.);
        }
        cx.notify();
    }

    fn motion_layer(&self, window: &Window, cx: &App) -> Option<Div> {
        let motion = self.motion.as_ref()?.as_ref().ok()?;
        let viewport = window.viewport_size();
        let top = if self.native { NATIVE_BAR_HEIGHT } else { px(0.) };
        let height = (viewport.height - top).max(px(0.));
        let (frame, _) = render_frame(
            motion.player.as_ref(),
            PictureFit::Auto,
            motion.status.display_size,
            &motion.frame,
            [viewport.width.into(), height.into()],
            FrameOutput::Window(window),
            cx,
        );
        Some(
            div()
                .absolute()
                .left_0()
                .top(top)
                .w(viewport.width)
                .h(height)
                .flex()
                .items_center()
                .justify_center()
                .child(frame),
        )
    }

    fn motion_controls(&self, cx: &Context<Self>) -> Option<Div> {
        self.pictures[self.index].motion.as_ref()?;
        let motion = self.motion.is_some();
        Some(
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(
                    self.motion
                        .as_ref()
                        .and_then(|state| state.as_ref().ok())
                        .map(|motion| {
                            let playing = motion.status.phase == Phase::Playing;
                            icon_control(
                                "photo-motion-play",
                                if playing { IconName::Pause } else { IconName::Play },
                                if playing {
                                    "暂停 Live Photo"
                                } else {
                                    "播放 Live Photo"
                                },
                            )
                            .on_click(cx.listener(|view, _, _, _| {
                                if let Some(Ok(motion)) = &view.motion {
                                    motion.player.send(if motion.status.phase == Phase::Ended {
                                        Command::Replay { revision: 0 }
                                    } else {
                                        Command::TogglePause
                                    });
                                }
                            }))
                        }),
                )
                .child(
                    control(
                        "photo-motion-mode",
                        "实况",
                        if motion {
                            "查看静态图片"
                        } else {
                            "播放实况"
                        },
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.motion.is_some() {
                            view.stop_motion(cx);
                        } else {
                            view.start_motion(window, cx);
                        }
                        cx.notify();
                    })),
                ),
        )
    }

    fn rotate(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.rotation.is_some() {
            return;
        }
        let Some(image) = self.image().cloned() else {
            return;
        };
        let rotate = cx.background_executor().spawn(async move {
            let mut frames = SmallVec::<[image::Frame; 1]>::new();
            for index in 0..image.frame_count() {
                let extent = image.size(index);
                let pixels = image::RgbaImage::from_raw(
                    extent.width.into(),
                    extent.height.into(),
                    image.as_bytes(index)?.to_vec(),
                )?;
                frames.push(image::Frame::from_parts(
                    image::imageops::rotate90(&pixels),
                    0,
                    0,
                    image.delay(index),
                ));
            }
            Some(Arc::new(RenderImage::new(frames)))
        });
        self.rotation = Some(cx.spawn_in(window, async move |view, cx| {
            let result = rotate.await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.rotation = None;
                if let Some(image) = result {
                    if let Some(previous) = view.rotated.replace(image) {
                        cx.defer(move |cx| cx.drop_image(previous, None));
                    }
                    view.camera = Camera::default();
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn copy_label(&self, cx: &App) -> &'static str {
        self.copied
            .as_ref()
            .map_or("复制", |feedback| feedback.read(cx).copied_label("复制"))
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copying.is_some() {
            return;
        }
        let Some(photo) = self.photo().cloned() else {
            return;
        };
        self.notice = None;
        if photo.original.format() == ImageFormat::Png {
            cx.write_to_clipboard(ClipboardItem::new_image(&photo.original));
            self.copied = Some(ui::feedback::Feedback::pulse(cx));
            cx.notify();
            return;
        }
        let copy = cx.background_executor().spawn(async move { photo.clipboard_image() });
        let index = self.index;
        self.copying = Some(cx.spawn_in(window, async move |view, cx| {
            let image = copy.await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.copying = None;
                if let Some(image) = &image {
                    cx.write_to_clipboard(ClipboardItem::new_image(image));
                    if view.index == index {
                        view.copied = Some(ui::feedback::Feedback::pulse(cx));
                    }
                } else {
                    view.notice = Some("复制图片失败。".into());
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(image) = self.photo().map(|photo| photo.original.clone()) else {
            return;
        };
        let extension = image.format().extension();
        let name = filename(&self.pictures[self.index].url, "bilibili-image");
        let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
        self.start_save(Save::Original { name: format!("{stem}.{extension}"), image }, window, cx);
    }

    fn start_save(&mut self, save: Save, window: &Window, cx: &mut Context<Self>) {
        if self.saving.pending() {
            return;
        }
        self.saving = SaveStatus::Pending;
        self.notice = None;
        save.start(window, cx, |view, status| view.saving = status);
        cx.notify();
    }

    pub fn open_native(
        open: OpenLightbox,
        window: &Window,
        cx: &mut App,
    ) -> gpui_kit::Task<gpui_kit::Result<()>> {
        Self::open_picture_window(open, None, window, cx)
    }

    fn open_picture_window(
        open: OpenLightbox,
        initial: Option<(Photo, Option<Arc<RenderImage>>)>,
        window: &Window,
        cx: &mut App,
    ) -> gpui_kit::Task<gpui_kit::Result<()>> {
        let display = window.display(cx).map(|display| display.id());
        let bounds = Bounds::centered(display, size(px(760.), px(560.)), cx);
        let toast = &cx.theme().notification;
        let min_width = (toast.width + toast.margins.left + toast.margins.right).max(px(410.));
        let mut options = WindowOptions {
            display_id: display,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(min_width, px(280.))),
            window_decorations: Some(WindowDecorations::Client),
            ..TitleBar::window_options()
        };
        if let Some(titlebar) = &mut options.titlebar {
            titlebar.title = Some("看图器 · GiliGili".into());
        }
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| Self::with_image(open, initial, window, cx))
        });
        cx.spawn(async move |_| opening.await.map(|_| ()))
    }

    fn pop_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening_window {
            return;
        }
        let Some(photo) = self.photo().cloned() else {
            return;
        };
        let open = OpenLightbox {
            pictures: self.pictures.clone(),
            index: self.index,
            presentation: PicturePresentation::Window,
        };
        let opening = Self::open_picture_window(open, Some((photo, self.rotated.clone())), window, cx);
        self.opening_window = true;
        cx.spawn_in(window, async move |view, cx| {
            let result = opening.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.opening_window = false;
                match result {
                    Ok(()) => view.dismiss(window, cx),
                    Err(error) => {
                        view.notice = Some(format!("无法打开独立窗口。{error}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if !modifiers.alt && !modifiers.platform && !modifiers.control {
            match event.keystroke.key.as_str() {
                "-" => self.zoom(0.8, None, window, cx),
                "=" | "+" => self.zoom(1.25, None, window, cx),
                "r" => self.rotate(window, cx),
                "z" if !event.is_held && ui_core::shortcuts::has_context(window, "InspectCover") => {
                    self.dismiss(window, cx);
                }
                "0" => {
                    self.camera = Camera::default();
                    cx.notify();
                }
                _ => {}
            }
        }
        cx.stop_propagation();
    }

    fn toolbar(&self, scale: f32, cx: &Context<Self>) -> Div {
        let ready = self.photo().is_some();
        div()
            .absolute()
            .bottom_4()
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .bg(rgba(0x21252cf5))
                    .occlude()
                    .border_1()
                    .border_color(rgba(0xffffff22))
                    .shadow_lg()
                    .child(
                        control("photo-smaller", "−", "缩小 (-)").disabled(!ready).on_click(
                            cx.listener(|view, _, window, cx| view.zoom(0.8, None, window, cx)),
                        ),
                    )
                    .child(
                        control("photo-fit", format!("{:.0}%", scale * 100.), "适应窗口 (0)")
                            .disabled(!ready)
                            .font_features(ui::tabular_numbers())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.camera = Camera::default();
                                cx.notify();
                            })),
                    )
                    .child(
                        control("photo-larger", "+", "放大 (+)").disabled(!ready).on_click(
                            cx.listener(|view, _, window, cx| view.zoom(1.25, None, window, cx)),
                        ),
                    )
                    .child(
                        control("photo-rotate", "↻", "顺时针旋转 (R)")
                            .disabled(!ready || self.rotation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| view.rotate(window, cx))),
                    )
                    .child(div().w(px(1.)).h_4().mx_1().bg(rgba(0xffffff25)))
                    .child(
                        control("photo-copy", self.copy_label(cx), "复制图片 (⌘/Ctrl+C)")
                            .min_w(px(66.))
                            .disabled(!ready || self.copying.is_some())
                            .on_click(cx.listener(|view, _, window, cx| view.copy(window, cx))),
                    )
                    .child(
                        control("photo-save", "保存", "保存原图 (⌘/Ctrl+S)")
                            .disabled(!ready || self.saving.pending())
                            .on_click(cx.listener(|view, _, window, cx| view.save(window, cx))),
                    )
                    .when(!self.native, |bar| {
                        bar.child(
                            control("photo-pop", "独立窗口", "独立窗口打开")
                                .disabled(!ready)
                                .on_click(cx.listener(|view, _, window, cx| view.pop_out(window, cx))),
                        )
                    })
                    .when(self.pictures.len() > 1, |bar| {
                        bar.child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(rgb(Palette::DARK.muted))
                                .font_features(ui::tabular_numbers())
                                .child(format!("{} / {}", self.index + 1, self.pictures.len())),
                        )
                    })
                    .children(self.motion_controls(cx)),
            )
    }

    fn native_toolbar(&self, scale: f32, resolution: Option<Size<u32>>, cx: &Context<Self>) -> TitleBar {
        let ready = self.photo().is_some();
        let still = self.motion.is_none();
        let controls = || {
            div()
                .flex()
                .items_center()
                .gap_1()
                .when(cfg!(target_os = "windows"), |group| group.occlude())
        };
        let bar = div()
            .flex()
            .items_center()
            .size_full()
            .min_w_0()
            .gap_1()
            .pr_2()
            .when_else(
                self.pictures.len() > 1,
                |bar| {
                    let navigation = controls()
                        .child(
                            icon_control("photo-prev", IconName::ChevronLeft, "上一张 (←)")
                                .disabled(self.index == 0)
                                .on_click(cx.listener(|view, _, window, cx| view.turn(-1, window, cx))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .flex_none()
                                .font_features(ui::tabular_numbers())
                                .child(format!("{} / {}", self.index + 1, self.pictures.len())),
                        )
                        .child(
                            icon_control("photo-next", IconName::ChevronRight, "下一张 (→)")
                                .disabled(self.index + 1 == self.pictures.len())
                                .on_click(cx.listener(|view, _, window, cx| view.turn(1, window, cx))),
                        );
                    bar.child(navigation)
                },
                |bar| {
                    bar.children(resolution.map(|size| {
                        div()
                            .text_xs()
                            .text_color(rgb(Palette::DARK.muted))
                            .font_features(ui::tabular_numbers())
                            .child(format!("{} × {}", size.width, size.height))
                    }))
                },
            )
            .children(
                self.motion_controls(cx)
                    .map(|group| group.when(cfg!(target_os = "windows"), |group| group.occlude())),
            )
            .child(div().flex_1().min_w(px(22.)).h_full());
        let actions = controls()
            .child(
                icon_control("photo-smaller", IconName::Minus, "缩小 (-)")
                    .disabled(!ready || !still)
                    .on_click(cx.listener(|view, _, window, cx| view.zoom(0.8, None, window, cx))),
            )
            .child(
                control(
                    "photo-fit",
                    format!("{:.0}%", scale * 100.),
                    if self.camera.scale.is_none() {
                        "原始大小"
                    } else {
                        "适应窗口 (0)"
                    },
                )
                .h(px(28.))
                .font_features(ui::tabular_numbers())
                .disabled(!ready || !still)
                .on_click(cx.listener(|view, _, window, cx| view.toggle_size(None, window, cx))),
            )
            .child(
                icon_control("photo-larger", IconName::Plus, "放大 (+)")
                    .disabled(!ready || !still)
                    .on_click(cx.listener(|view, _, window, cx| view.zoom(1.25, None, window, cx))),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgba(0xffffff25)))
            .child(
                control("photo-copy", self.copy_label(cx), "复制图片 (⌘/Ctrl+C)")
                    .h(px(28.))
                    .min_w(px(66.))
                    .disabled(!ready || self.copying.is_some())
                    .on_click(cx.listener(|view, _, window, cx| view.copy(window, cx))),
            )
            .child(
                icon_control("photo-save", IconName::Download, "保存原图 (⌘/Ctrl+S)")
                    .disabled(!ready || self.saving.pending())
                    .on_click(cx.listener(|view, _, window, cx| view.save(window, cx))),
            );
        cx.global::<ui_core::services::CurrentSettings>()
            .0
            .window
            .titlebar()
            .h(NATIVE_BAR_HEIGHT)
            .pl(px(if cfg!(target_os = "macos") { 78. } else { 8. }))
            .border_b_0()
            .bg(rgb(0x0a0c10))
            .child(bar.child(actions))
    }
}

fn control(id: &'static str, label: impl Into<gpui_kit::SharedString>, tooltip: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .tooltip(tooltip)
        .accessibility_label(tooltip)
        .text_color(rgb(Palette::DARK.ink))
}

fn icon_control(id: &'static str, icon: IconName, tooltip: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .size(px(28.))
        .px_0()
        .rounded_md()
        .icon(Icon::new(icon).size(px(15.)))
        .tooltip(tooltip)
        .accessibility_label(tooltip)
        .text_color(rgb(Palette::DARK.ink))
}

impl Render for Lightbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let image = self.image().cloned();
        let extent = image.as_deref().map(|image| native_size(image, window));
        let resolution = image.as_ref().map(|image| image.size(0).map(u32::from));
        let still = self.motion.is_none();
        let motion_has_frame = self
            .motion
            .as_ref()
            .and_then(|motion| motion.as_ref().ok())
            .is_some_and(|motion| motion.frame.read(cx).current.is_some());
        let frame = extent.map(|native| self.camera.frame(native, viewport));
        let scale =
            extent.map_or(1., |native| self.camera.scale.unwrap_or_else(|| fit(native, viewport)));
        let metadata = self.photo().map(|photo| {
            let size = photo.pixels.size(0);
            format!(
                "{} × {} · {}",
                u32::from(size.width),
                u32::from(size.height),
                photo.original.format().extension().to_ascii_uppercase()
            )
        });
        let notice = self
            .notice
            .as_deref()
            .or_else(|| self.saving.message())
            .or_else(|| self.motion.as_ref()?.as_ref().err().map(String::as_str));
        let gallery = cx.weak_entity();
        let pictures = self.pictures.clone();
        let picture = pictures[self.index].clone();
        div()
            .id("comment-lightbox")
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .bg(rgba(if self.native { 0x0a0c10ff } else { 0x0a0c10d9 }))
            .text_color(rgb(Palette::DARK.ink))
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|view, _: &ClosePhoto, window, cx| view.dismiss(window, cx)))
            .on_action(cx.listener(|view, _: &CopyPhoto, window, cx| view.copy(window, cx)))
            .on_action(cx.listener(|view, _: &SavePhoto, window, cx| view.save(window, cx)))
            .on_action(cx.listener(|view, _: &PreviousPhoto, window, cx| view.turn(-1, window, cx)))
            .on_action(cx.listener(|view, _: &NextPhoto, window, cx| view.turn(1, window, cx)))
            .on_key_down(cx.listener(Self::key_down))
            .on_pinch(cx.listener(|view, event: &gpui_kit::PinchEvent, window, cx| {
                if event.delta.is_finite() && event.delta != 0. {
                    view.zoom(1. + event.delta, Some(event.position), window, cx);
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("lightbox-canvas")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &gpui_kit::MouseDownEvent, _, cx| {
                            if still
                                && let Some(native) = extent
                                && view.camera.begin_drag(native, viewport, event.position)
                            {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |view, event: &gpui_kit::MouseMoveEvent, _, cx| {
                        let changed = if event.pressed_button == Some(MouseButton::Left)
                            && let Some(native) = extent
                            && still
                        {
                            view.camera.drag_to(native, viewport, event.position)
                        } else {
                            view.camera.end_drag()
                        };
                        if changed {
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            if view.camera.end_drag() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            if view.camera.end_drag() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(cx.listener(move |view, event, window, cx| {
                        let gpui_kit::ClickEvent::Mouse(event) = event else {
                            return;
                        };
                        if frame.is_some_and(|bounds| bounds.contains(&event.down.position)) || !still {
                            if event.up.click_count == 2 {
                                view.toggle_size(Some(event.up.position), window, cx);
                            }
                        } else if !view.native
                            && (event.up.position - event.down.position).magnitude() < 5.
                        {
                            view.dismiss(window, cx);
                        }
                    }))
                    .on_scroll(cx.listener(move |view, event: &gpui_kit::ScrollEvent, window, cx| {
                        let delta = event.delta.pixel_delta(px(24.));
                        if still
                            && let (Some(native), Some(frame)) = (extent, frame)
                            && tall(native)
                            && frame.size.height > viewport.height - px(128.)
                            && !event.modifiers.control
                            && !event.modifiers.platform
                        {
                            view.camera.pan(native, viewport, delta);
                            cx.notify();
                        } else if delta.y != px(0.) {
                            view.zoom(
                                (f32::from(delta.y) * 0.004).clamp(-0.5, 0.5).exp(),
                                Some(event.position),
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    }))
                    .children(image.zip(frame).filter(|_| !motion_has_frame).map(|(image, frame)| {
                        div()
                            .absolute()
                            .left(frame.origin.x)
                            .top(frame.origin.y)
                            .w(frame.size.width)
                            .h(frame.size.height)
                            .when(still, |picture| {
                                picture.cursor(if self.camera.is_dragging() {
                                    CursorStyle::ClosedHand
                                } else {
                                    CursorStyle::OpenHand
                                })
                            })
                            .child(
                                img(image)
                                    .id(("lightbox-picture", self.index))
                                    .size_full()
                                    .object_fit(ObjectFit::Fill),
                            )
                    }))
                    .children(self.motion_layer(window, cx))
                    .children(match &self.load {
                        _ if motion_has_frame => None,
                        Load::Loading { .. } => Some(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child("正在加载原图…"),
                        ),
                        Load::Failed(error) => Some(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .items_center()
                                .justify_center()
                                .child(format!("无法加载原图。{error}"))
                                .child(control("photo-retry", "重试", "重新加载原图").on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.load = Load::start(
                                            view.pictures[view.index].url.clone(),
                                            cx,
                                            |view, load| view.load = load,
                                        );
                                        cx.notify();
                                    }),
                                )),
                        ),
                        Load::Ready(_) => None,
                    })
                    .context_menu(move |menu, _, _| {
                        let save = gallery.clone();
                        let link = picture.url.clone();
                        let url = image_url(&link);
                        let all = pictures.clone();
                        let menu = menu
                            .item(PopupMenuItem::new("保存原图").on_click(move |_, window, cx| {
                                let _ = save.update(cx, |view, cx| view.save(window, cx));
                            }))
                            .item(crate::ui::feedback::copy_text_item("复制图片链接", link));
                        let menu = if let Some(url) = url {
                            menu.item(
                                PopupMenuItem::new("在浏览器打开图片")
                                    .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                            )
                        } else {
                            menu
                        };
                        let menu = if pictures.len() > 1 {
                            let save = gallery.clone();
                            menu.item(PopupMenuItem::new("保存全部图片").on_click(
                                move |_, window, cx| {
                                    let images = all.iter().map(|picture| picture.url.clone()).collect();
                                    let _ = save.update(cx, |view, cx| {
                                        view.start_save(Save::All(images), window, cx)
                                    });
                                },
                            ))
                        } else {
                            menu
                        };
                        if let Some(url) = picture.motion.clone() {
                            let save = gallery.clone();
                            menu.item(PopupMenuItem::new("保存 Live Photo 视频").on_click(
                                move |_, window, cx| {
                                    let _ = save.update(cx, |view, cx| {
                                        view.start_save(Save::Video(url.clone()), window, cx)
                                    });
                                },
                            ))
                        } else {
                            menu
                        }
                    }),
            )
            .children(self.native.then(|| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .child(ui::theme::GalleryTheme::scope(
                        self.native_toolbar(scale, resolution, cx),
                        cx,
                    ))
            }))
            .children((!self.native).then(|| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(44.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(metadata.map(|text| {
                                div()
                                    .text_xs()
                                    .text_color(rgb(Palette::DARK.muted))
                                    .font_features(ui::tabular_numbers())
                                    .child(text)
                            }))
                            .child(
                                control("photo-close", "×", "关闭 (Esc)").on_click(
                                    cx.listener(|view, _, window, cx| view.dismiss(window, cx)),
                                ),
                            ),
                    )
            }))
            .when(!self.native && self.pictures.len() > 1, |root| {
                root.child(
                    div()
                        .absolute()
                        .left_2()
                        .top(gpui_kit::relative(0.5))
                        .rounded_full()
                        .bg(rgba(0x21252cdd))
                        .occlude()
                        .child(
                            control("photo-prev", "‹", "上一张 (←)")
                                .disabled(self.index == 0)
                                .on_click(cx.listener(|view, _, window, cx| view.turn(-1, window, cx))),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .right_2()
                        .top(gpui_kit::relative(0.5))
                        .rounded_full()
                        .bg(rgba(0x21252cdd))
                        .occlude()
                        .child(
                            control("photo-next", "›", "下一张 (→)")
                                .disabled(self.index + 1 >= self.pictures.len())
                                .on_click(cx.listener(|view, _, window, cx| view.turn(1, window, cx))),
                        ),
                )
            })
            .children(notice.map(|notice| {
                div()
                    .absolute()
                    .left_0()
                    .bottom_16()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .rounded_full()
                            .bg(rgba(0x21252cf5))
                            .px_3()
                            .py_1()
                            .text_sm()
                            .child(notice.to_owned()),
                    )
            }))
            .children((!self.native).then(|| self.toolbar(scale, cx)))
    }
}
