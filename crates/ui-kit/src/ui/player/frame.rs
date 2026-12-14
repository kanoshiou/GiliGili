use std::{cell::Cell, fs, path::PathBuf, rc::Rc, sync::Arc};

use gpui_kit::{
    BackgroundExecutor, Context, Div, Entity, EntityId, ObjectFit, Pixels, RenderImage, Size, Task,
    Window, canvas, div, img, prelude::*, px, size,
};
use media_core::playback::{BgraImage, Frame, PictureFit, Player, SharedFrame, StartupStage, StartupTrace};
use smallvec::smallvec;
use ui_core::playback::FrameOutput;
#[cfg(target_os = "macos")]
use ui_core::services::CurrentSettings;

use super::ASPECT_RATIO;

#[derive(Clone)]
pub struct RenderedFrame {
    pub image: Arc<RenderImage>,
    shared: Option<SharedFrame>,
}

impl RenderedFrame {
    fn new(frame: Frame) -> Self {
        let (image, shared) = match frame {
            Frame::Pixels(pixels) => {
                (RenderImage::new(smallvec![image::Frame::new(pixels.into_bgra())]), None)
            }
            Frame::Shared(frame) => (RenderImage::from_video_frame(frame.clone()), Some(frame)),
        };
        Self { image: Arc::new(image), shared }
    }

    pub fn capture(
        &self,
        player: Option<&dyn Player>,
    ) -> impl Future<Output = Result<BgraImage, String>> + Send + use<> {
        self.capture_within(player, None)
    }

    pub fn capture_within(
        &self,
        player: Option<&dyn Player>,
        bounds: Option<[u32; 2]>,
    ) -> impl Future<Output = Result<BgraImage, String>> + Send + use<> {
        #[cfg(target_os = "macos")]
        let core_video = self.shared.clone();
        #[cfg(not(target_os = "macos"))]
        let capture = self
            .shared
            .as_ref()
            .map(|frame| Ok::<_, &str>(player.ok_or("播放器已关闭。")?.capture(frame.clone())));
        #[cfg(target_os = "macos")]
        let _ = player;
        #[cfg(not(target_os = "macos"))]
        let _ = bounds;
        let image = self.image.clone();
        async move {
            #[cfg(target_os = "macos")]
            if let Some(SharedFrame::CoreVideo(frame)) = core_video {
                return match bounds {
                    Some(bounds) => frame.capture_within(bounds),
                    None => frame.capture(),
                };
            }
            #[cfg(not(target_os = "macos"))]
            if let Some(capture) = capture {
                return capture?.await;
            }
            let size = image.size(0);
            let bytes = image.as_bytes(0).ok_or("截图中没有画面。")?;
            image::RgbaImage::from_raw(size.width.into(), size.height.into(), bytes.to_vec())
                .map(BgraImage::from_bgra)
                .ok_or_else(|| "截图尺寸无效。".into())
        }
    }
}

#[derive(Default)]
pub struct VideoFrame {
    pub current: Option<RenderedFrame>,
    first_paint: Option<Rc<FirstPaint>>,
    #[cfg(target_os = "macos")]
    sdr_to_hdr: bool,
    #[cfg(target_os = "macos")]
    _settings: Option<gpui_kit::Subscription>,
}

struct FirstPaint {
    trace: Option<StartupTrace>,
    owner: EntityId,
    scheduled: Cell<bool>,
}

impl VideoFrame {
    pub fn for_playback(_cx: &mut Context<Self>) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            sdr_to_hdr: _cx
                .try_global::<CurrentSettings>()
                .is_some_and(|settings| settings.0.media.sdr_to_hdr),
            #[cfg(target_os = "macos")]
            _settings: Some(_cx.observe_global::<CurrentSettings>(|view, cx| {
                let enabled = cx.global::<CurrentSettings>().0.media.sdr_to_hdr;
                if view.sdr_to_hdr != enabled {
                    view.sdr_to_hdr = enabled;
                    if let Some(SharedFrame::CoreVideo(frame)) =
                        view.current.as_ref().and_then(|frame| frame.shared.as_ref())
                    {
                        frame.set_sdr_to_hdr(enabled);
                        cx.notify();
                    }
                }
            })),
            ..Self::default()
        }
    }

    fn prepare(&self, frame: Frame) -> RenderedFrame {
        #[cfg(target_os = "macos")]
        if let Frame::Shared(SharedFrame::CoreVideo(frame)) = &frame {
            frame.set_sdr_to_hdr(self.sdr_to_hdr);
        }
        RenderedFrame::new(frame)
    }

    pub fn replace(&mut self, frame: Option<Frame>, window: &mut Window, cx: &mut Context<Self>) {
        if frame.is_none() {
            self.clear(Some(window), cx);
            return;
        }
        let new = frame.map(|frame| self.prepare(frame));
        let presented = self.first_paint.is_none()
            && self
                .current
                .as_ref()
                .zip(new.as_ref())
                .is_some_and(|(old, new)| cx.present_video_image(&old.image, &new.image, window));
        self.swap_image(new, window, cx);
        if !presented {
            cx.notify();
        }
    }

    pub fn replace_for_layout(&mut self, frame: Frame, window: &mut Window, cx: &mut Context<Self>) {
        self.swap_image(Some(self.prepare(frame)), window, cx);
        cx.notify();
    }

    fn swap_image(&mut self, new: Option<RenderedFrame>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = std::mem::replace(&mut self.current, new) {
            cx.drop_image(old.image, Some(window));
        }
    }

    pub fn clear(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let tracking = self.first_paint.take().is_some();
        if let Some(old) = self.current.take() {
            cx.drop_image(old.image, window);
            cx.notify();
        } else if tracking {
            cx.notify();
        }
    }

    pub fn waiting_for_first_paint(&self) -> bool {
        self.current.is_none() || self.first_paint.is_some()
    }

    pub fn track_first_paint(&mut self, trace: Option<StartupTrace>, owner: EntityId) {
        self.first_paint = Some(Rc::new(FirstPaint { trace, owner, scheduled: Cell::default() }));
    }

    pub fn end_first_paint(&mut self, stage: StartupStage) {
        if let Some(paint) = self.first_paint.take()
            && !paint.scheduled.get()
            && let Some(trace) = paint.trace
        {
            trace.mark(stage);
        }
    }
}

impl Render for VideoFrame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = cx.weak_entity();
        div()
            .relative()
            .size_full()
            .children(
                self.current
                    .as_ref()
                    .map(|frame| img(frame.image.clone()).size_full().object_fit(ObjectFit::Fill)),
            )
            .children(self.first_paint.clone().map(|paint| {
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if paint.scheduled.replace(true) {
                            return;
                        }
                        if let Some(trace) = paint.trace {
                            trace.mark(StartupStage::FirstFramePaintPass);
                        }
                        window.on_next_frame(move |_, cx| {
                            let completed = frame
                                .update(cx, |frame, _| {
                                    if frame
                                        .first_paint
                                        .as_ref()
                                        .is_some_and(|current| Rc::ptr_eq(current, &paint))
                                    {
                                        frame.first_paint = None;
                                        return true;
                                    }
                                    false
                                })
                                .unwrap_or(false);
                            if completed {
                                cx.notify(paint.owner);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0()
            }))
    }
}

pub fn render_frame(
    player: &dyn Player,
    fit: PictureFit,
    display_size: Option<[u32; 2]>,
    frame: &Entity<VideoFrame>,
    available: [f32; 2],
    output: FrameOutput<'_>,
) -> (Div, Size<Pixels>) {
    let window = match output {
        FrameOutput::Window(window) | FrameOutput::Preserve(window) => window,
    };
    let scale = window.scale_factor();
    let (width, height) = video_layout(fit, available, display_size, scale);
    if matches!(output, FrameOutput::Window(_)) && !window.is_fullscreen_transitioning() {
        player.resize(width.min(available[0]), height.min(available[1]), scale);
    }
    let picture = size(px(width), px(height));
    (
        div()
            .flex_none()
            .w(picture.width)
            .h(picture.height)
            .child(frame.clone()),
        picture,
    )
}

fn video_layout(mode: PictureFit, stage: [f32; 2], display: Option<[u32; 2]>, scale: f32) -> (f32, f32) {
    let [width, height] = stage;
    let [source_width, source_height] = display.unwrap_or([640, 360]);
    let source_width = (source_width as f32 / scale).max(1.);
    let source_height = (source_height as f32 / scale).max(1.);
    match mode {
        PictureFit::Stretch => (width, height),
        PictureFit::Width => (width, width * source_height / source_width),
        PictureFit::Height => (height * source_width / source_height, height),
        PictureFit::Original => (source_width, source_height),
        PictureFit::Auto | PictureFit::Crop | PictureFit::ScaleDown => {
            let x = width / source_width;
            let y = height / source_height;
            let scale = match mode {
                PictureFit::Crop => x.max(y),
                PictureFit::ScaleDown => x.min(y).min(1.),
                _ => x.min(y),
            };
            (source_width * scale, source_height * scale)
        }
        PictureFit::FourThree | PictureFit::SixteenNine => {
            let ratio = if mode == PictureFit::FourThree {
                4. / 3.
            } else {
                ASPECT_RATIO
            };
            let height = height.min(width / ratio);
            (height * ratio, height)
        }
    }
}

pub fn save_png(
    frame: RenderedFrame,
    player: Option<&dyn Player>,
    executor: &BackgroundExecutor,
) -> Task<Result<PathBuf, String>> {
    let image = frame.capture(player);
    executor.spawn(async move { write_png(image.await?) })
}

fn write_png(image: BgraImage) -> Result<PathBuf, String> {
    let directory = dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Pictures")))
        .ok_or("找不到图片目录。")?
        .join("GiliGili");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = directory.join(format!("截图-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S-%9f")));
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    image
        .into_rgba()
        .write_to(file.as_file_mut(), image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    file.persist_noclobber(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn sdr_to_hdr_tracks_playback_settings_without_affecting_previews() {
    use gpui_kit::{TestAppContext, TestDispatcher};

    let app = TestAppContext::build(TestDispatcher::new(0), None);
    let (player, preview) = app.update(|cx| {
        let mut settings = CurrentSettings(Default::default());
        settings.0.media.sdr_to_hdr = true;
        cx.set_global(settings);
        (cx.new(VideoFrame::for_playback), cx.new(|_| VideoFrame::default()))
    });
    for enabled in [true, false, true] {
        app.update(|cx| {
            let mut settings = cx.global::<CurrentSettings>().0.clone();
            settings.media.sdr_to_hdr = enabled;
            CurrentSettings::publish(settings, cx);
        });
        app.update(|cx| {
            assert_eq!(player.read(cx).sdr_to_hdr, enabled);
            assert!(!preview.read(cx).sdr_to_hdr);
        });
    }
}
