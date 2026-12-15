mod metal;
mod scaler;
mod videotoolbox;

use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::{self, NonNull},
    rc::Rc,
    sync::Arc,
};

use glow::HasContext;
use libmpv2::Mpv;
use libmpv2_sys as sys;
use media_core::playback::{Frame, SharedFrame, EnhancementState};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBufferCreate, CVPixelBufferGetIOSurface, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferOpenGLCompatibilityKey,
    kCVPixelFormatType_32BGRA, kCVPixelFormatType_ARGB2101010LEPacked, kCVReturnSuccess as CV_SUCCESS,
};
use objc2_io_surface::IOSurfaceRef;
use video_frame::{
    ImportFeedback,
    macos::{Frame as CoreVideoFrame, Planes},
};

use super::{RenderContext, end_param, param, render_image};

const POOL_CAPACITY: u32 = 3;
const CGL_COLOR_SIZE: u32 = 8;
const CGL_ALPHA_SIZE: u32 = 11;
const CGL_ACCELERATED: u32 = 73;
const CGL_OPENGL_PROFILE: u32 = 99;
const CGL_OPENGL_3_2_CORE: u32 = 0x3200;

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameLayout {
    pq: bool,
    size: [u32; 2],
    rotation: i64,
    mirrored: bool,
}

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    #[link_name = "glGetString"]
    fn gl_get_string(name: u32) -> *const u8;
    fn CGLChoosePixelFormat(attributes: *const u32, format: *mut *mut c_void, screens: *mut i32) -> i32;
    fn CGLDestroyPixelFormat(format: *mut c_void) -> i32;
    fn CGLCreateContext(format: *mut c_void, share: *mut c_void, context: *mut *mut c_void) -> i32;
    fn CGLSetCurrentContext(context: *mut c_void) -> i32;
    fn CGLDestroyContext(context: *mut c_void) -> i32;
    fn CGLTexImageIOSurface2D(
        context: *mut c_void,
        target: u32,
        internal_format: u32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        surface: *const IOSurfaceRef,
        plane: u32,
    ) -> i32;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Direct,
    Apple,
    Spatial([u32; 2]),
    Anime4kS,
    Anime4kM,
}

pub(super) struct NativeRenderer<'mpv> {
    mpv: &'mpv Mpv,
    context: RenderContext<'mpv>,
    gl: Rc<glow::Context>,
    framebuffer: Option<Framebuffer>,
    shared: Option<SharedOutput>,
    native: Option<videotoolbox::VideoToolbox>,
    visible: Option<Presentation>,
    metal: Option<metal::Metal>,
    scaler: Option<scaler::Scaler>,
    pending: Option<metal::Submission>,
    metal_failed: bool,
    layout: Option<FrameLayout>,
    redraw: bool,
    submission: Submission,
    pub(super) max_size: u32,
    cgl: Cgl,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Submission {
    #[default]
    Idle,
    Blocked,
    Ready,
}

impl<'mpv> NativeRenderer<'mpv> {
    pub(super) fn new(mpv: &'mpv Mpv, shared: bool, allow_native: bool) -> Result<Self, String> {
        let cgl = Cgl::new()?;
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                CString::new(name).map_or(ptr::null_mut(), |name| get_proc_address(&name))
            })
        };
        let max_size = unsafe {
            gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE)
                .min(gl.get_parameter_i32(glow::MAX_RECTANGLE_TEXTURE_SIZE))
        };
        let max_size = u32::try_from(max_size)
            .ok()
            .filter(|max_size| *max_size > 0)
            .ok_or("CGL 纹理尺寸无效")?;
        let max_texture_size = u32::try_from(unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) })
            .ok()
            .filter(|size| *size > 0)
            .ok_or("CGL 纹理尺寸无效")?;
        let gl = Rc::new(gl);
        let mut init = sys::mpv_opengl_init_params {
            get_proc_address: Some(mpv_get_proc_address),
            get_proc_address_ctx: ptr::null_mut(),
        };
        let context = RenderContext::new(
            mpv,
            c"opengl",
            &[param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                ptr::from_mut(&mut init).cast(),
            )],
        )?;
        Ok(Self {
            mpv,
            context,
            gl: gl.clone(),
            framebuffer: None,
            shared: shared.then(|| SharedOutput::new(gl)),
            native: (shared && allow_native)
                .then(videotoolbox::VideoToolbox::load)
                .flatten(),
            visible: None,
            metal: None,
            scaler: None,
            pending: None,
            metal_failed: false,
            layout: None,
            redraw: false,
            submission: Submission::Idle,
            max_size: max_size.min(max_texture_size),
            cgl,
        })
    }

    pub(super) fn backend(&self) -> media_core::playback::FrameBackend {
        if self.shared.is_some() {
            media_core::playback::FrameBackend::CoreVideo
        } else {
            media_core::playback::FrameBackend::Pixels
        }
    }

    pub(super) fn supports_hdr(&self) -> bool {
        self.shared
            .as_ref()
            .is_some_and(|shared| shared.feedback.failure().is_none())
    }

    pub(super) fn has_videotoolbox(&self) -> bool {
        self.native.as_ref().is_some_and(|native| !native.import_failed())
    }

    pub(super) fn can_process(&self, rotation: i64) -> bool {
        self.native.is_some() && !self.metal_failed && rotation.rem_euclid(360) == 0
    }

    pub(super) fn apple_state(&self) -> EnhancementState {
        self.scaler.as_ref().map_or(
            if self.layout.is_none() {
                EnhancementState::Pending
            } else {
                EnhancementState::Unavailable
            },
            |s| s.state,
        )
    }

    pub(super) fn direct(&self) -> bool {
        self.visible.as_ref().is_some_and(|frame| frame.mode == Mode::Direct)
    }

    pub(super) fn context_mut(&mut self) -> &mut RenderContext<'mpv> {
        &mut self.context
    }

    pub(super) fn needs_retry(&self) -> bool {
        self.submission == Submission::Blocked
            || self.shared.as_ref().is_some_and(|shared| shared.pending.is_some())
    }

    pub(super) fn has_deferred_submission(&self) -> bool {
        self.submission == Submission::Ready
    }

    pub(super) fn submission_blocked(&self) -> bool {
        self.submission == Submission::Blocked
    }

    pub(super) fn import_failed(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(videotoolbox::VideoToolbox::import_failed)
            || self
                .shared
                .as_ref()
                .is_some_and(|shared| shared.feedback.failure().is_some())
    }

    pub(super) fn redraw(&mut self) {
        self.redraw = true;
    }

    pub(super) fn trim(&mut self) {
        self.reset();
        self.trim_metal();
        if let Some(shared) = &mut self.shared {
            shared.trim();
        }
        self.framebuffer = None;
    }

    pub(super) fn frame(
        &mut self,
        size: [u32; 2],
        rotation: i64,
        mirrored: bool,
        native_mode: Option<Mode>,
        pq: bool,
    ) -> Result<Option<Frame>, String> {
        if let Some(error) = self
            .shared
            .as_ref()
            .and_then(|shared| shared.feedback.failure())
            .map(str::to_owned)
        {
            self.fallback(&error);
        }
        if self
            .native
            .as_ref()
            .is_some_and(videotoolbox::VideoToolbox::import_failed)
        {
            self.native = None;
            self.metal = None;
            self.reset();
            self.redraw = true;
        }
        let layout = FrameLayout { size, rotation, mirrored, pq };
        let updated = self.context.has_frame();
        if let Some(scaler) = &mut self.scaler {
            match scaler.poll() {
                None if scaler.pending => return Ok(None),
                None => {}
                Some(scaler::Event::Unavailable) => return Err("Apple 低延迟超分不可用".into()),
                Some(scaler::Event::Ready) => self.redraw = self.visible.is_some(),
                Some(scaler::Event::Output(_)) if self.visible.is_none() => {}
                Some(scaler::Event::Failed(error)) => {
                    eprintln!("{error}，切换缩放算法");
                    return Err(error);
                }
                Some(scaler::Event::Output(None)) => {
                    self.submission = Submission::Blocked;
                    self.redraw = true;
                    return Ok(None);
                }
                Some(scaler::Event::Output(Some(output)))
                    if self.layout == Some(layout) && !self.redraw =>
                {
                    let source = self.visible.as_ref().ok_or("超分缺少原始帧")?.source.clone();
                    let feedback = self.native.as_ref().ok_or("VideoToolbox 不可用")?.feedback.clone();
                    self.pending =
                        self.submit_metal(source, metal::Filter::Apple(output), mirrored, feedback)?;
                    if self.pending.is_none() {
                        self.redraw = true;
                        self.submission = Submission::Blocked;
                    }
                    return Ok(None);
                }
                Some(scaler::Event::Output(Some(_))) => self.redraw = true,
            }
        }
        let changed = self.redraw || self.layout.is_some_and(|previous| previous != layout);
        let mut requested =
            std::mem::take(&mut self.submission) != Submission::Idle || updated || changed;

        if let Some(pending) = self.pending.take() {
            match pending.complete() {
                Ok(false) => {
                    self.pending = Some(pending);
                    return Ok(None);
                }
                Ok(true) if !changed => {
                    if updated {
                        self.submission = Submission::Ready;
                    }
                    return Ok(Some(Frame::Shared(SharedFrame::CoreVideo(pending.frame))));
                }
                Ok(true) => self.redraw = true,
                Err(error) => {
                    self.disable_metal(&error);
                    requested = true;
                }
            }
        }
        if let Some(shared) = &mut self.shared {
            match shared.poll(layout) {
                Ok(Some(frame)) if !self.redraw => {
                    if requested {
                        self.submission = Submission::Ready;
                    }
                    return Ok(Some(frame));
                }
                Ok(_) if shared.pending.is_some() => {
                    if requested {
                        self.submission = Submission::Blocked;
                    }
                    return Ok(None);
                }
                Ok(_) => {}
                Err(error) => {
                    self.fallback(&error);
                    requested = true;
                }
            }
        }
        if !requested && !self.recover_first_frame() {
            return Ok(None);
        }

        let previous = self.layout.replace(layout);
        let force = std::mem::take(&mut self.redraw);
        if rotation.rem_euclid(360) == 0
            && let Some(native) = &self.native
            && let Some(mode) = native_mode
        {
            let source = if updated {
                native.frame(&self.context)
            } else {
                self.visible
                    .as_ref()
                    .map(|frame| frame.source.clone())
                    .or_else(|| native.frame(&self.context))
            };
            if let Some(source) = source {
                let feedback = native.feedback.clone();
                let mode = if mode == Mode::Apple {
                    let config = scaler::Config::new(&source, size);
                    if self.scaler.as_ref().is_none_or(|s| s.config != config) {
                        let wake = self.context.wake.clone().ok_or("超分缺少渲染通知")?;
                        self.scaler = Some(scaler::Scaler::new(config, feedback.clone(), wake)?);
                    }
                    if let Some(scaler) = &mut self.scaler
                        && scaler.state == EnhancementState::Submitted
                    {
                        scaler.submit(source.clone())?;
                        self.accept_native(source, mode);
                        return Ok(None);
                    }
                    Mode::Direct
                } else if source.yuv().is_some_and(|yuv| yuv.planes == Planes::EightBit) {
                    mode
                } else {
                    Mode::Direct
                };
                if !updated
                    && !force
                    && previous.is_some_and(|p| p.mirrored == mirrored)
                    && self.visible.as_ref().is_some_and(|frame| frame.mode == mode)
                {
                    return Ok(None);
                }
                if mode == Mode::Direct && !mirrored {
                    self.trim_metal();
                    self.accept_native(source.clone(), mode);
                    return Ok(Some(Frame::Shared(SharedFrame::CoreVideo(source))));
                }
                if !self.metal_failed {
                    let filter = match mode {
                        Mode::Direct => metal::Filter::Mirror,
                        Mode::Spatial(target) => metal::Filter::Spatial(target),
                        Mode::Anime4kS | Mode::Anime4kM => {
                            metal::Filter::Anime4k { quality: mode == Mode::Anime4kM }
                        }
                        Mode::Apple => return Err("Apple 低延迟超分尚未完成".into()),
                    };
                    match self.submit_metal(source.clone(), filter, mirrored, feedback) {
                        Ok(job) => {
                            self.accept_native(source, mode);
                            self.pending = job;
                            if self.pending.is_none() {
                                self.redraw = true;
                                self.submission = Submission::Blocked;
                            }
                            return Ok(None);
                        }
                        Err(error) => self.disable_metal(&error),
                    }
                }
            }
        }
        self.trim_metal();
        if native_mode.is_some_and(|mode| !matches!(mode, Mode::Direct | Mode::Apple)) {
            return Err("当前视频帧无法使用 Metal 超分辨率".into());
        }
        self.scaler = None;
        self.visible = None;
        self.render_legacy(layout)
    }

    fn recover_first_frame(&self) -> bool {
        self.layout.is_none()
            && self
                .mpv
                .get_property::<i64>("frame-drop-count")
                .is_ok_and(|count| count > 0)
            && crate::playback::read_flag(self.mpv, "vo-configured").unwrap_or(false)
    }

    fn trim_metal(&mut self) {
        if let Some(metal) = &mut self.metal {
            metal.trim();
        }
    }

    fn accept_native(&mut self, source: Arc<CoreVideoFrame>, mode: Mode) {
        self.visible = Some(Presentation { source, mode });
        if let Some(shared) = &mut self.shared {
            shared.slots = None;
        }
    }

    fn submit_metal(
        &mut self,
        source: Arc<CoreVideoFrame>,
        filter: metal::Filter,
        mirrored: bool,
        feedback: Arc<ImportFeedback>,
    ) -> Result<Option<metal::Submission>, String> {
        objc2::rc::autoreleasepool(|_| {
            let wake = self.context.wake.clone().ok_or("Metal 缺少渲染通知")?;
            let metal = match &mut self.metal {
                Some(metal) => metal,
                None => self.metal.insert(metal::Metal::new()?),
            };
            metal.submit(source, filter, mirrored, feedback, wake)
        })
    }

    fn render_legacy(&mut self, layout: FrameLayout) -> Result<Option<Frame>, String> {
        let size = layout.size;
        self.redraw = false;
        if let Some(shared) = &mut self.shared {
            let slot = match &mut shared.slots {
                Some(slots) if slots.size == size && slots.pq == layout.pq => match slots.available() {
                    Some(slot) => Some(slot),
                    None => {
                        self.submission = Submission::Blocked;
                        return Ok(None);
                    }
                },
                _ => None,
            };
            match shared
                .submit(&self.context, &self.cgl, layout, slot)
                .and_then(|()| shared.poll(layout))
            {
                Ok(frame) => return Ok(frame),
                Err(error) => {
                    self.fallback(&error);
                    if layout.pq {
                        self.submission = Submission::Ready;
                        return Ok(None);
                    }
                }
            }
        }
        let framebuffer = match &mut self.framebuffer {
            Some(framebuffer) => framebuffer,
            None => self.framebuffer.insert(Framebuffer::new(self.gl.clone())?),
        };
        let frame = framebuffer.render_pixels(&self.context, size)?;
        self.redraw = false;
        Ok(Some(Frame::Pixels(frame)))
    }

    fn disable_metal(&mut self, error: &str) {
        eprintln!("Metal 视频处理失败（{error}），已切换到 libmpv 渲染");
        self.metal = None;
        self.metal_failed = true;
        self.redraw = true;
    }

    fn reset(&mut self) {
        self.scaler = None;
        self.discard_pending_frame();
    }

    pub(super) fn discard_pending_frame(&mut self) {
        self.redraw = false;
        self.visible = None;
        self.cancel_output();
    }

    pub(super) fn cancel_submission(&mut self) {
        self.scaler = None;
        self.cancel_output();
    }

    fn cancel_output(&mut self) {
        self.submission = Submission::Idle;
        self.pending = None;
        if let Some(pending) = self.shared.as_mut().and_then(|shared| shared.pending.as_mut()) {
            pending.layout = None;
        }
    }

    fn fallback(&mut self, error: &str) {
        eprintln!("视频共享失败（{error}），已切换到 OpenGL 像素输出");
        self.shared = None;
        self.native = None;
        self.metal = None;
        self.reset();
        self.redraw = true;
    }
}

struct Presentation {
    source: Arc<CoreVideoFrame>,
    mode: Mode,
}

struct SharedOutput {
    gl: Rc<glow::Context>,
    feedback: Arc<ImportFeedback>,
    slots: Option<SharedSlots>,
    pending: Option<PendingFrame>,
}

struct PendingFrame {
    slot: usize,
    fence: glow::NativeFence,
    layout: Option<FrameLayout>,
}

impl SharedOutput {
    fn new(gl: Rc<glow::Context>) -> Self {
        Self {
            gl,
            feedback: Arc::default(),
            slots: None,
            pending: None,
        }
    }

    fn trim(&mut self) {
        if let Some(pending) = self.pending.take() {
            unsafe { self.gl.delete_sync(pending.fence) };
        }
        self.slots = None;
    }

    fn poll(&mut self, layout: FrameLayout) -> Result<Option<Frame>, String> {
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        let gl = &self.gl;
        match unsafe { gl.client_wait_sync(pending.fence, 0, 0) } {
            glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
                unsafe { gl.delete_sync(pending.fence) };
                if pending.layout != Some(layout) {
                    return Ok(None);
                }
                let frame = self.slot(pending.slot)?.frame.clone();
                Ok(Some(Frame::Shared(SharedFrame::CoreVideo(frame))))
            }
            glow::TIMEOUT_EXPIRED => {
                self.pending = Some(pending);
                Ok(None)
            }
            status => {
                self.pending = Some(pending);
                Err(format!("CGL 视频帧同步失败（{status:#x}）"))
            }
        }
    }

    fn submit(
        &mut self,
        context: &RenderContext<'_>,
        cgl: &Cgl,
        layout: FrameLayout,
        slot: Option<usize>,
    ) -> Result<(), String> {
        let slot = match slot {
            Some(slot) => slot,
            None => {
                self.slots = None;
                self.slots =
                    Some(SharedSlots::new(&self.gl, cgl, layout.size, layout.pq, &self.feedback)?);
                0
            }
        };
        let framebuffer = self.slot(slot)?.framebuffer;
        draw(context, framebuffer, layout.size, layout.pq)?;
        let fence = unsafe {
            let fence = self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
            self.gl.flush();
            fence
        };
        self.pending = Some(PendingFrame { slot, fence, layout: Some(layout) });
        Ok(())
    }

    fn slot(&self, index: usize) -> Result<&SharedSlot, String> {
        self.slots
            .as_ref()
            .and_then(|slots| slots.slots.get(index))
            .ok_or_else(|| "CGL 视频帧没有对应的共享槽位".into())
    }
}

impl Drop for SharedOutput {
    fn drop(&mut self) {
        self.trim();
    }
}

struct SharedSlots {
    pq: bool,
    size: [u32; 2],
    slots: [SharedSlot; 3],
}

impl SharedSlots {
    fn new(
        gl: &Rc<glow::Context>,
        cgl: &Cgl,
        size: [u32; 2],
        pq: bool,
        feedback: &Arc<ImportFeedback>,
    ) -> Result<Self, String> {
        let surface = CFDictionary::<CFType, CFType>::empty();
        let yes = CFBoolean::new(true);
        let attrs = CFDictionary::from_slices(
            &unsafe {
                [
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                    kCVPixelBufferOpenGLCompatibilityKey,
                ]
            },
            &[&*surface as &CFType, yes, yes],
        );
        let make_slot = || SharedSlot::new(gl, cgl, size, pq, attrs.as_opaque(), feedback.clone());
        Ok(Self {
            size,
            pq,
            slots: [make_slot()?, make_slot()?, make_slot()?],
        })
    }

    fn available(&mut self) -> Option<usize> {
        self.slots
            .iter_mut()
            .position(|slot| Arc::get_mut(&mut slot.frame).is_some())
    }
}

struct SharedSlot {
    gl: Rc<glow::Context>,
    frame: Arc<CoreVideoFrame>,
    texture: glow::NativeTexture,
    framebuffer: glow::NativeFramebuffer,
}

impl SharedSlot {
    fn new(
        gl: &Rc<glow::Context>,
        cgl: &Cgl,
        [width, height]: [u32; 2],
        pq: bool,
        attrs: &CFDictionary,
        feedback: Arc<ImportFeedback>,
    ) -> Result<Self, String> {
        let mut buffer = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                if pq {
                    kCVPixelFormatType_ARGB2101010LEPacked
                } else {
                    kCVPixelFormatType_32BGRA
                },
                Some(attrs),
                NonNull::from(&mut buffer),
            )
        };
        if status != CV_SUCCESS {
            return Err(format!("CoreVideo 视频帧分配失败（{status}）"));
        }
        let buffer = NonNull::new(buffer).ok_or("CoreVideo 未返回视频帧")?;
        let buffer = unsafe { CFRetained::from_raw(buffer) };
        let surface =
            CVPixelBufferGetIOSurface(Some(&buffer)).ok_or("CoreVideo 视频帧缺少 IOSurface")?;
        let texture = unsafe { gl.create_texture()? };
        let framebuffer =
            unsafe { gl.create_framebuffer().inspect_err(|_| gl.delete_texture(texture))? };
        let slot = Self {
            gl: gl.clone(),
            frame: Arc::new(CoreVideoFrame::new(buffer, feedback)),
            texture,
            framebuffer,
        };
        unsafe {
            gl.bind_texture(glow::TEXTURE_RECTANGLE, Some(texture));
            gl.tex_parameter_i32(glow::TEXTURE_RECTANGLE, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            let status = CGLTexImageIOSurface2D(
                cgl.0.as_ptr(),
                glow::TEXTURE_RECTANGLE,
                if pq { glow::RGB10_A2 } else { glow::RGBA8 },
                width as i32,
                height as i32,
                glow::BGRA,
                if pq {
                    glow::UNSIGNED_INT_2_10_10_10_REV
                } else {
                    glow::UNSIGNED_INT_8_8_8_8_REV
                },
                CFRetained::as_ptr(&surface).as_ptr(),
                0,
            );
            gl.bind_texture(glow::TEXTURE_RECTANGLE, None);
            if status != 0 {
                return Err(format!("CGL 导入 IOSurface 失败（{status}）"));
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_RECTANGLE,
                Some(texture),
                0,
            );
        }
        check_complete(gl)?;
        Ok(slot)
    }
}

impl Drop for SharedSlot {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_texture(self.texture);
        }
    }
}

struct Framebuffer {
    gl: Rc<glow::Context>,
    handle: glow::NativeFramebuffer,
    pixels: glow::NativeRenderbuffer,
    pixel_size: Option<[u32; 2]>,
}

impl Framebuffer {
    fn new(gl: Rc<glow::Context>) -> Result<Self, String> {
        let handle = unsafe { gl.create_framebuffer()? };
        let pixels = unsafe {
            gl.create_renderbuffer()
                .inspect_err(|_| gl.delete_framebuffer(handle))?
        };
        Ok(Self { gl, handle, pixels, pixel_size: None })
    }

    fn render_pixels(
        &mut self,
        context: &RenderContext<'_>,
        size: [u32; 2],
    ) -> Result<super::BgraImage, String> {
        let gl = &self.gl;
        let [width, height] = size.map(|side| side as i32);
        if self.pixel_size != Some(size) {
            unsafe {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(self.pixels));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width, height);
                gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.handle));
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::RENDERBUFFER,
                    Some(self.pixels),
                );
            }
            check_complete(gl)?;
            self.pixel_size = Some(size);
        }
        draw(context, self.handle, size, false)?;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        let error = unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.handle));
            gl.read_pixels(
                0,
                0,
                width,
                height,
                glow::BGRA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            gl.get_error()
        };
        if error != glow::NO_ERROR {
            return Err(format!("CGL 读取画面失败（{error:#x}）"));
        }
        render_image(size, pixels, 0)
    }
}

fn check_complete(gl: &glow::Context) -> Result<(), String> {
    let (status, error) = unsafe {
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        (status, gl.get_error())
    };
    if status != glow::FRAMEBUFFER_COMPLETE || error != glow::NO_ERROR {
        return Err(format!("CGL 帧缓冲不可用（{status:#x}/{error:#x}）"));
    }
    Ok(())
}

fn draw(
    context: &RenderContext<'_>,
    framebuffer: glow::NativeFramebuffer,
    [width, height]: [u32; 2],
    pq: bool,
) -> Result<(), String> {
    let mut fbo = sys::mpv_opengl_fbo {
        fbo: framebuffer.0.get() as i32,
        w: width as i32,
        h: height as i32,
        internal_format: if pq { glow::RGB10_A2 } else { glow::RGBA8 } as i32,
    };
    let mut block_for_target_time = 1;
    context.render(&mut [
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_FBO,
            ptr::from_mut(&mut fbo).cast(),
        ),
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            ptr::from_mut(&mut block_for_target_time).cast(),
        ),
        end_param(),
    ])
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_renderbuffer(self.pixels);
            self.gl.delete_framebuffer(self.handle);
        }
    }
}

struct Cgl(NonNull<c_void>);

impl Cgl {
    fn new() -> Result<Self, String> {
        let attributes = [
            CGL_OPENGL_PROFILE,
            CGL_OPENGL_3_2_CORE,
            CGL_ACCELERATED,
            CGL_COLOR_SIZE,
            24,
            CGL_ALPHA_SIZE,
            8,
            0,
        ];
        let mut format = ptr::null_mut();
        let mut screens = 0;
        let status = unsafe { CGLChoosePixelFormat(attributes.as_ptr(), &mut format, &mut screens) };
        if status != 0 || format.is_null() {
            return Err(format!("CGL 像素格式不可用（{status}）"));
        }
        let mut context = ptr::null_mut();
        let status = unsafe {
            let status = CGLCreateContext(format, ptr::null_mut(), &mut context);
            CGLDestroyPixelFormat(format);
            status
        };
        if status != 0 {
            return Err(format!("CGL 上下文创建失败（{status}）"));
        }
        let context = Self(NonNull::new(context).ok_or("CGL 未返回上下文")?);
        let status = unsafe { CGLSetCurrentContext(context.0.as_ptr()) };
        if status != 0 {
            return Err(format!("CGL 无法绑定到渲染线程（{status}）"));
        }
        Ok(context)
    }
}

impl Drop for Cgl {
    fn drop(&mut self) {
        unsafe {
            CGLSetCurrentContext(ptr::null_mut());
            CGLDestroyContext(self.0.as_ptr());
        }
    }
}

fn get_proc_address(name: &CStr) -> *mut c_void {
    unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }
}

unsafe extern "C" fn mpv_get_proc_address(_context: *mut c_void, name: *const c_char) -> *mut c_void {
    let name = unsafe { CStr::from_ptr(name) };
    match name.to_bytes() {
        b"glGetString" => mpv_gl_get_string as *mut c_void,
        b"glQueryCounter"
        | b"glQueryCounterEXT"
        | b"glGetQueryObjecti64v"
        | b"glGetQueryObjecti64vEXT"
        | b"glGetQueryObjectui64v"
        | b"glGetQueryObjectui64vEXT" => ptr::null_mut(),
        _ => get_proc_address(name),
    }
}

unsafe extern "C" fn mpv_gl_get_string(name: u32) -> *const u8 {
    let value = unsafe { gl_get_string(name) };
    if name == glow::VERSION && !value.is_null() {
        c"3.2".as_ptr().cast()
    } else {
        value
    }
}
