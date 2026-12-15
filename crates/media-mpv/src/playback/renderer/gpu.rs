mod shared;

use std::{
    collections::{BTreeMap, btree_map::Entry},
    ffi::{CStr, c_char, c_void},
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt},
        },
    },
    path::{Path, PathBuf},
    ptr,
    rc::Rc,
    sync::{Mutex, OnceLock},
};

use glow::HasContext;
use khronos_egl as egl;
use libmpv2::Mpv;
use libmpv2_sys as sys;

use media_core::playback::{BgraImage, Frame, HardwareDecode, SharedFrame};

use super::{RenderContext, end_param, param, render_image};
use shared::{SharedPool, Slot};

type Egl = egl::DynamicInstance<egl::EGL1_5>;

const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31d8;
const PLATFORM_SURFACELESS_MESA: egl::Enum = 0x31dd;
const PLATFORM_DEVICE_EXT: egl::Enum = 0x313f;
const DEVICE_EXT: egl::Int = 0x322c;
const DRM_RENDER_NODE_FILE_EXT: egl::Int = 0x3377;

static EGL: OnceLock<Result<Egl, String>> = OnceLock::new();
static DISPLAY_USERS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
static SURFACELESS_RENDER_NODE: OnceLock<Option<PathBuf>> = OnceLock::new();

pub(super) struct GpuRenderer<'mpv> {
    context: RenderContext<'mpv>,
    output: Output,
    pub(super) max_size: u32,
    pub(super) compute: bool,
    layout: Option<([u32; 2], i64, bool)>,
    redraw: bool,
    _render_node: Option<File>,
    _egl: EglContext,
}

enum Output {
    Pixels { framebuffer: Framebuffer, retired: Vec<Slot> },
    Shared(SharedPool),
}

impl Output {
    fn fallback(&mut self, reason: &str) -> Result<&mut Framebuffer, String> {
        if let Self::Shared(pool) = self {
            let (framebuffer, retired) = pool.retire().map_err(|error| {
                format!("视频共享失败（{reason}），无法切换到 OpenGL 像素输出（{error}）")
            })?;
            *self = Self::Pixels { framebuffer, retired };
            eprintln!("视频共享失败（{reason}），已切换到 OpenGL 像素输出");
        }
        let Self::Pixels { framebuffer, .. } = self else {
            unreachable!()
        };
        Ok(framebuffer)
    }
}

impl<'mpv> GpuRenderer<'mpv> {
    pub(super) fn new(
        mpv: &'mpv Mpv,
        hardware_decode: HardwareDecode,
        target: Option<&video_frame::linux::Target>,
    ) -> Result<Self, String> {
        if let Some(target) = target {
            match Self::open_shared(mpv, hardware_decode, target) {
                Ok(renderer) => return Ok(renderer),
                Err(error) => eprintln!("视频共享初始化失败（{error}）"),
            }
        }
        let (egl, gl) = if !dri_prime_requested()
            && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
        {
            Self::open_gl(EglPlatform::Wayland).or_else(|_| Self::open_gl(EglPlatform::Surfaceless))?
        } else {
            Self::open_gl(EglPlatform::Surfaceless)?
        };
        let limits = gpu_limits(&gl);
        if hardware_decode == HardwareDecode::Auto
            && egl.surface.is_none()
            && let Some(path) = SURFACELESS_RENDER_NODE
                .get_or_init(|| Display::open(PLATFORM_SURFACELESS_MESA).ok()?.render_node())
                .as_deref()
                .and_then(Path::to_str)
        {
            let _ = mpv.set_property("vaapi-device", path);
        }
        let render_node = egl
            .display
            .render_node()
            .and_then(|path| OpenOptions::new().read(true).write(true).open(path).ok());
        let output = Output::Pixels {
            framebuffer: Framebuffer::new(gl)?,
            retired: Vec::new(),
        };
        Self::initialize(mpv, egl, render_node, output, limits)
    }

    fn open_shared(
        mpv: &'mpv Mpv,
        hardware_decode: HardwareDecode,
        target: &video_frame::linux::Target,
    ) -> Result<Self, String> {
        let render_node = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target.render_node)
            .map_err(|error| format!("打开显卡渲染节点失败（{error}）"))?;
        let node = render_node
            .metadata()
            .ok()
            .and_then(node_id)
            .ok_or("EGL 渲染节点无效")?;
        let (egl, gl) = Self::open_gl(EglPlatform::Device(node))?;
        let limits = gpu_limits(&gl);
        let pool = SharedPool::new(
            &egl.display,
            gl,
            render_node.try_clone().map_err(|error| error.to_string())?,
            target.hdr,
        )?;
        let renderer = Self::initialize(mpv, egl, Some(render_node), Output::Shared(pool), limits)?;
        if hardware_decode != HardwareDecode::Off
            && let Some(path) = target.render_node.to_str()
        {
            let _ = mpv.set_property("vaapi-device", path);
        }
        Ok(renderer)
    }

    fn initialize(
        mpv: &'mpv Mpv,
        egl: EglContext,
        render_node: Option<File>,
        output: Output,
        (max_size, compute): (u32, bool),
    ) -> Result<Self, String> {
        let mut drm = sys::mpv_opengl_drm_params_v2 {
            fd: -1,
            crtc_id: -1,
            connector_id: -1,
            atomic_request_ptr: ptr::null_mut(),
            render_fd: render_node.as_ref().map_or(-1, AsRawFd::as_raw_fd),
        };
        let mut init = sys::mpv_opengl_init_params {
            get_proc_address: Some(get_proc_address),
            get_proc_address_ctx: ptr::from_ref(egl.display.api).cast_mut().cast(),
        };
        let extra = [
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                ptr::from_mut(&mut init).cast(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_DRM_DISPLAY_V2,
                ptr::from_mut(&mut drm).cast(),
            ),
        ];
        let context = RenderContext::new(mpv, c"opengl", &extra)?;
        Ok(Self {
            context,
            output,
            max_size,
            compute,
            layout: None,
            redraw: false,
            _render_node: render_node,
            _egl: egl,
        })
    }

    fn open_gl(platform: EglPlatform) -> Result<(EglContext, Rc<glow::Context>), String> {
        let egl = EglContext::open(platform)?;
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.display
                    .api
                    .get_proc_address(name)
                    .map_or(ptr::null(), |address| address as *const _)
            })
        };
        let renderer = unsafe { gl.get_parameter_string(glow::RENDERER) }.to_ascii_lowercase();
        if ["llvmpipe", "softpipe", "swrast", "software", "swiftshader"]
            .iter()
            .any(|name| renderer.contains(name))
        {
            return Err("OpenGL 硬件加速不可用".into());
        }
        Ok((egl, Rc::new(gl)))
    }

    pub(super) fn backend(&self) -> media_core::playback::FrameBackend {
        if matches!(&self.output, Output::Shared(pool) if pool.import_failure().is_none()) {
            media_core::playback::FrameBackend::DmaBuf
        } else {
            media_core::playback::FrameBackend::Pixels
        }
    }

    pub(super) fn supports_hdr(&self) -> bool {
        matches!(&self.output, Output::Shared(pool) if pool.hdr && pool.import_failure().is_none())
    }

    pub(super) fn needs_retry(&self) -> bool {
        self.redraw
    }

    pub(super) fn import_failed(&self) -> bool {
        matches!(&self.output, Output::Shared(pool) if pool.import_failure().is_some())
    }

    pub(super) fn redraw(&mut self) {
        self.redraw = true;
    }

    pub(super) fn context_mut(&mut self) -> &mut RenderContext<'mpv> {
        &mut self.context
    }

    pub(super) fn trim(&mut self) {
        match &mut self.output {
            Output::Shared(pool) => pool.trim(),
            Output::Pixels { framebuffer, retired } => {
                retired.retain(Slot::is_leased);
                framebuffer.trim();
            }
        }
    }

    pub(super) fn frame(
        &mut self,
        size: [u32; 2],
        rotation: i64,
        mirrored: bool,
        presentation: video_frame::Presentation,
    ) -> Result<Option<Frame>, String> {
        let pq = presentation.range == video_frame::VideoRange::Pq;
        if let Output::Pixels { retired, .. } = &mut self.output {
            retired.retain(Slot::is_leased);
        }
        if let Output::Shared(pool) = &self.output
            && let Some(reason) = pool.import_failure().map(str::to_owned)
        {
            self.output.fallback(&reason)?;
            self.redraw = true;
        }
        let layout = (size, rotation, mirrored);
        let has_frame = self.context.has_frame();
        if !has_frame && !self.redraw && self.layout.is_none_or(|previous| previous == layout) {
            return Ok(None);
        }
        let frame = match &mut self.output {
            Output::Pixels { framebuffer, .. } => framebuffer.render(&self.context, size)?,
            Output::Shared(pool) => {
                match pool.render(&self.context, size, presentation.range, mirrored) {
                    Ok(Some(frame)) => Frame::Shared(SharedFrame::DmaBuf(frame)),
                    Ok(None) => {
                        if has_frame {
                            self.context.skip_frame()?;
                        }
                        self.redraw = true;
                        return Ok(None);
                    }
                    Err(error) => {
                        self.redraw = true;
                        let output = self.output.fallback(&error)?;
                        if pq {
                            return Ok(None);
                        }
                        output.render(&self.context, size)?
                    }
                }
            }
        };
        self.layout = Some(layout);
        self.redraw = false;
        Ok(Some(frame))
    }

    pub(super) fn capture(&self, frame: &video_frame::linux::Frame) -> Result<BgraImage, String> {
        let slots = match &self.output {
            Output::Shared(pool) => &pool.slots,
            Output::Pixels { retired, .. } if !retired.is_empty() => retired,
            Output::Pixels { .. } => return Err("视频画面不可用".into()),
        };
        Slot::capture(slots, frame)
    }
}

fn gpu_limits(gl: &glow::Context) -> (u32, bool) {
    let v = gl.version();
    let max_size = unsafe {
        gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE)
            .min(gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE)) as u32
    };
    (max_size, !v.is_embedded && (v.major, v.minor) >= (4, 3))
}

fn draw(
    context: &RenderContext<'_>,
    size: [u32; 2],
    fbo: glow::NativeFramebuffer,
    pq: bool,
) -> Result<(), String> {
    let mut fbo = sys::mpv_opengl_fbo {
        fbo: fbo.0.get() as i32,
        w: size[0] as i32,
        h: size[1] as i32,
        internal_format: if pq { glow::RGB10_A2 } else { glow::RGBA8 } as i32,
    };
    let mut block = 0_i32;
    context.render(&mut [
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_FBO,
            ptr::from_mut(&mut fbo).cast(),
        ),
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            ptr::from_mut(&mut block).cast(),
        ),
        end_param(),
    ])
}

fn read_pixels(
    gl: &glow::Context,
    fbo: glow::NativeFramebuffer,
    [width, height]: [u32; 2],
) -> Result<Vec<u8>, String> {
    let mut pixels = vec![0_u8; width as usize * height as usize * 4];
    let error = unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
        gl.read_pixels(
            0,
            0,
            width as i32,
            height as i32,
            glow::BGRA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.get_error()
    };
    if error != glow::NO_ERROR {
        return Err(format!("OpenGL 读取画面失败（{error:#x}）"));
    }
    Ok(pixels)
}

struct Framebuffer {
    gl: Rc<glow::Context>,
    fbo: glow::NativeFramebuffer,
    color: glow::NativeRenderbuffer,
    pq: bool,
    size: [u32; 2],
}

impl Framebuffer {
    fn new(gl: Rc<glow::Context>) -> Result<Self, String> {
        unsafe {
            let fbo = gl.create_framebuffer()?;
            let color = gl.create_renderbuffer().inspect_err(|_| gl.delete_framebuffer(fbo))?;
            Ok(Self { gl, fbo, color, pq: false, size: [0, 0] })
        }
    }

    fn trim(&mut self) {
        if self.size != [0, 0] {
            unsafe {
                self.gl.bind_renderbuffer(glow::RENDERBUFFER, Some(self.color));
                self.gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, 0, 0);
                self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            }
            self.size = [0, 0];
        }
    }

    fn resize(&mut self, size: [u32; 2], pq: bool) -> Result<(), String> {
        if self.size == size && self.pq == pq {
            return Ok(());
        }
        let [width, height] = size.map(|axis| axis as i32);
        let status = unsafe {
            self.gl.bind_renderbuffer(glow::RENDERBUFFER, Some(self.color));
            self.gl.renderbuffer_storage(
                glow::RENDERBUFFER,
                if pq { glow::RGB10_A2 } else { glow::RGBA8 },
                width,
                height,
            );
            self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            self.gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::RENDERBUFFER,
                Some(self.color),
            );
            let status = self.gl.check_framebuffer_status(glow::FRAMEBUFFER);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            status
        };
        if status != glow::FRAMEBUFFER_COMPLETE {
            return Err(format!("OpenGL 帧缓冲不可用（{status:#x}）"));
        }
        self.size = size;
        self.pq = pq;
        Ok(())
    }

    fn flip_into(&self, destination: glow::NativeFramebuffer) -> Result<(), String> {
        let [w, h] = self.size.map(|side| side as i32);
        let gl = &self.gl;
        let error = unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(destination));
            gl.blit_framebuffer(0, 0, w, h, w, 0, 0, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.get_error()
        };
        if error != glow::NO_ERROR {
            return Err(format!("OpenGL 镜像输出失败（{error:#x}）"));
        }
        Ok(())
    }

    fn render(&mut self, context: &RenderContext<'_>, size: [u32; 2]) -> Result<Frame, String> {
        self.resize(size, false)?;
        draw(context, size, self.fbo, false)?;
        let pixels = read_pixels(&self.gl, self.fbo, size)?;
        Ok(Frame::Pixels(render_image(size, pixels, 0)?))
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_renderbuffer(self.color);
            self.gl.delete_framebuffer(self.fbo);
        }
    }
}

fn dri_prime_requested() -> bool {
    std::env::var_os("DRI_PRIME").is_some_and(|value| !value.is_empty() && value != "0")
}

enum EglPlatform {
    Wayland,
    Surfaceless,
    Device(u64),
}

struct Display {
    api: &'static Egl,
    handle: egl::Display,
}

impl Display {
    fn open(platform: egl::Enum) -> Result<Self, String> {
        Self::open_platform(platform, ptr::null_mut())
    }

    fn open_device(node: u64) -> Result<Self, String> {
        type QueryDevices =
            unsafe extern "system" fn(egl::Int, *mut *mut c_void, *mut egl::Int) -> egl::Boolean;

        let api = Self::api()?;
        let query_devices: QueryDevices =
            unsafe { std::mem::transmute(procedure(api, "eglQueryDevicesEXT")?) };
        let mut count = 0;
        if unsafe { query_devices(0, ptr::null_mut(), &mut count) } == egl::FALSE || count <= 0 {
            return Err("EGL 没有可用的显卡设备".into());
        }
        let mut devices = vec![ptr::null_mut(); count as usize];
        if unsafe { query_devices(count, devices.as_mut_ptr(), &mut count) } == egl::FALSE {
            return Err("EGL 无法枚举显卡设备".into());
        }
        let device = devices
            .into_iter()
            .take(count as usize)
            .filter(|device| !device.is_null())
            .find(|&device| {
                Self::device_render_node(api, device)
                    .and_then(|path| fs::metadata(path).ok())
                    .and_then(node_id)
                    == Some(node)
            })
            .ok_or("EGL 无法匹配 Vulkan 渲染节点")?;
        let display = Self::open_platform(PLATFORM_DEVICE_EXT, device)?;
        if display
            .display_render_node()
            .and_then(|path| fs::metadata(path).ok())
            .and_then(node_id)
            != Some(node)
        {
            return Err("EGL 显示设备与 Vulkan 渲染节点不一致".into());
        }
        Ok(display)
    }

    fn api() -> Result<&'static Egl, String> {
        EGL.get_or_init(|| unsafe { Egl::load_required() }.map_err(|error| error.to_string()))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn open_platform(platform: egl::Enum, native_display: *mut c_void) -> Result<Self, String> {
        let api = Self::api()?;
        let mut users = DISPLAY_USERS.lock().map_err(|_| "EGL 显示设备状态不可用")?;
        let handle = unsafe { api.get_platform_display(platform, native_display, &[egl::ATTRIB_NONE]) }
            .map_err(|error| error.to_string())?;
        match users.entry(handle.as_ptr() as usize) {
            Entry::Occupied(mut users) => *users.get_mut() += 1,
            Entry::Vacant(users) => {
                api.initialize(handle).map_err(|error| error.to_string())?;
                users.insert(1);
            }
        }
        Ok(Self { api, handle })
    }

    fn render_node(&self) -> Option<PathBuf> {
        if dri_prime_requested() {
            return None;
        }
        self.display_render_node()
    }

    fn display_render_node(&self) -> Option<PathBuf> {
        type QueryDisplay =
            unsafe extern "system" fn(egl::EGLDisplay, egl::Int, *mut egl::Attrib) -> egl::Boolean;
        let query_display = self.api.get_proc_address("eglQueryDisplayAttribEXT")?;
        let query_display: QueryDisplay = unsafe { std::mem::transmute(query_display) };
        let mut device = 0;
        if unsafe { query_display(self.handle.as_ptr(), DEVICE_EXT, &mut device) } == egl::FALSE
            || device == 0
        {
            return None;
        }
        Self::device_render_node(self.api, device as *mut c_void)
    }

    fn device_render_node(api: &Egl, device: *mut c_void) -> Option<PathBuf> {
        type QueryDevice = unsafe extern "system" fn(*mut c_void, egl::Int) -> *const c_char;
        let query_device: QueryDevice =
            unsafe { std::mem::transmute(api.get_proc_address("eglQueryDeviceStringEXT")?) };
        let node = unsafe { query_device(device, DRM_RENDER_NODE_FILE_EXT) };
        if node.is_null() {
            return None;
        }
        let node = unsafe { CStr::from_ptr(node) };
        Some(std::ffi::OsStr::from_bytes(node.to_bytes()).into())
    }
}

fn node_id(metadata: fs::Metadata) -> Option<u64> {
    metadata.file_type().is_char_device().then(|| metadata.rdev())
}

fn procedure(api: &Egl, name: &str) -> Result<extern "system" fn(), String> {
    api.get_proc_address(name).ok_or_else(|| format!("EGL 缺少 {name}"))
}

impl Drop for Display {
    fn drop(&mut self) {
        let mut users = DISPLAY_USERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = self.handle.as_ptr() as usize;
        let Some(count) = users.get_mut(&key) else {
            eprintln!("EGL 显示设备没有登记记录。");
            return;
        };
        *count -= 1;
        if *count == 0 {
            let _ = self.api.terminate(self.handle);
            users.remove(&key);
        }
    }
}

struct EglContext {
    display: Display,
    surface: Option<egl::Surface>,
    context: Option<egl::Context>,
}

impl EglContext {
    fn open(platform: EglPlatform) -> Result<Self, String> {
        let (display, surface_type) = match platform {
            EglPlatform::Wayland => (Display::open(PLATFORM_WAYLAND_KHR)?, egl::WINDOW_BIT),
            EglPlatform::Surfaceless => (Display::open(PLATFORM_SURFACELESS_MESA)?, egl::PBUFFER_BIT),
            EglPlatform::Device(node) => (Display::open_device(node)?, egl::PBUFFER_BIT),
        };
        let mut state = Self { display, surface: None, context: None };
        let Display { api, handle } = state.display;
        api.bind_api(egl::OPENGL_API).map_err(|error| error.to_string())?;
        let config = api
            .choose_first_config(
                handle,
                &[
                    egl::SURFACE_TYPE,
                    surface_type,
                    egl::RENDERABLE_TYPE,
                    egl::OPENGL_BIT,
                    egl::RED_SIZE,
                    8,
                    egl::GREEN_SIZE,
                    8,
                    egl::BLUE_SIZE,
                    8,
                    egl::ALPHA_SIZE,
                    8,
                    egl::NONE,
                ],
            )
            .map_err(|error| error.to_string())?
            .ok_or("EGL 没有可用的 OpenGL 配置")?;
        if surface_type == egl::PBUFFER_BIT {
            state.surface = Some(
                api.create_pbuffer_surface(handle, config, &[egl::WIDTH, 1, egl::HEIGHT, 1, egl::NONE])
                    .map_err(|error| error.to_string())?,
            );
        }
        state.context = Some(
            api.create_context(
                handle,
                config,
                None,
                &[
                    egl::CONTEXT_MAJOR_VERSION,
                    3,
                    egl::CONTEXT_MINOR_VERSION,
                    3,
                    egl::CONTEXT_OPENGL_PROFILE_MASK,
                    egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
                    egl::NONE,
                ],
            )
            .map_err(|error| error.to_string())?,
        );
        api.make_current(handle, state.surface, state.surface, state.context)
            .map_err(|error| error.to_string())?;
        Ok(state)
    }
}

impl Drop for EglContext {
    fn drop(&mut self) {
        let Display { api, handle } = self.display;
        let _ = api.release_thread();
        if let Some(context) = self.context {
            let _ = api.destroy_context(handle, context);
        }
        if let Some(surface) = self.surface {
            let _ = api.destroy_surface(handle, surface);
        }
    }
}

unsafe extern "C" fn get_proc_address(context: *mut c_void, name: *const c_char) -> *mut c_void {
    let egl = unsafe { &*context.cast::<Egl>() };
    let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
        return ptr::null_mut();
    };
    egl.get_proc_address(name)
        .map_or(ptr::null_mut(), |address| address as *mut _)
}
