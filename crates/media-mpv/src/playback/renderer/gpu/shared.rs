use std::{
    ffi::c_void,
    fs::File,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr,
    rc::Rc,
    sync::{Arc, Weak},
    time::Duration,
};

use gbm::{BufferObjectFlags, Device, Modifier};
use glow::HasContext;
use khronos_egl as egl;
use media_core::playback::BgraImage;
use video_frame::{
    ImportFeedback, VideoRange,
    linux::{Buffer, Frame},
};

use super::{Display, Framebuffer, procedure, read_pixels, render_image};

const POOL_SIZE: usize = 4;
const LINUX_DMA_BUF_EXT: egl::Enum = 0x3270;
const LINUX_DRM_FOURCC_EXT: egl::Int = 0x3271;
const DMA_BUF_PLANE0_FD_EXT: egl::Int = 0x3272;
const DMA_BUF_PLANE0_OFFSET_EXT: egl::Int = 0x3273;
const DMA_BUF_PLANE0_PITCH_EXT: egl::Int = 0x3274;
const DMA_BUF_PLANE0_MODIFIER_LO_EXT: egl::Int = 0x3443;
const DMA_BUF_PLANE0_MODIFIER_HI_EXT: egl::Int = 0x3444;
const SYNC_NATIVE_FENCE_ANDROID: egl::Enum = 0x3144;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);

type CreateImage = unsafe extern "system" fn(
    egl::EGLDisplay,
    egl::EGLContext,
    egl::Enum,
    egl::EGLClientBuffer,
    *const egl::Int,
) -> *mut c_void;
type DestroyImage = unsafe extern "system" fn(egl::EGLDisplay, *mut c_void) -> egl::Boolean;
type BindImage = unsafe extern "system" fn(u32, *mut c_void);
type CreateSync = unsafe extern "system" fn(egl::EGLDisplay, egl::Enum, *const egl::Int) -> *mut c_void;
type DestroySync = unsafe extern "system" fn(egl::EGLDisplay, *mut c_void) -> egl::Boolean;
type DupFence = unsafe extern "system" fn(egl::EGLDisplay, *mut c_void) -> egl::Int;

struct Interop {
    display: egl::Display,
    gl: Rc<glow::Context>,
    import_feedback: Arc<ImportFeedback>,
    create_image: CreateImage,
    destroy_image: DestroyImage,
    bind_image: BindImage,
    create_sync: CreateSync,
    destroy_sync: DestroySync,
    dup_fence: DupFence,
}

impl Interop {
    fn new(display: &Display, gl: Rc<glow::Context>) -> Result<Self, String> {
        let extensions = display
            .api
            .query_string(Some(display.handle), egl::EXTENSIONS)
            .map_err(|error| error.to_string())?
            .to_str()
            .map_err(|error| error.to_string())?;
        for extension in [
            "EGL_EXT_image_dma_buf_import_modifiers",
            "EGL_ANDROID_native_fence_sync",
        ] {
            if !extensions.split_ascii_whitespace().any(|item| item == extension) {
                return Err(format!("EGL 缺少 {extension}"));
            }
        }
        Ok(unsafe {
            Self {
                display: display.handle,
                gl,
                import_feedback: Arc::default(),
                create_image: std::mem::transmute::<extern "system" fn(), CreateImage>(procedure(
                    display.api,
                    "eglCreateImageKHR",
                )?),
                destroy_image: std::mem::transmute::<extern "system" fn(), DestroyImage>(procedure(
                    display.api,
                    "eglDestroyImageKHR",
                )?),
                bind_image: std::mem::transmute::<extern "system" fn(), BindImage>(procedure(
                    display.api,
                    "glEGLImageTargetTexture2DOES",
                )?),
                create_sync: std::mem::transmute::<extern "system" fn(), CreateSync>(procedure(
                    display.api,
                    "eglCreateSyncKHR",
                )?),
                destroy_sync: std::mem::transmute::<extern "system" fn(), DestroySync>(procedure(
                    display.api,
                    "eglDestroySyncKHR",
                )?),
                dup_fence: std::mem::transmute::<extern "system" fn(), DupFence>(procedure(
                    display.api,
                    "eglDupNativeFenceFDANDROID",
                )?),
            }
        })
    }

    fn fence(&self) -> Result<OwnedFd, String> {
        let display = self.display.as_ptr();
        let sync = unsafe { (self.create_sync)(display, SYNC_NATIVE_FENCE_ANDROID, ptr::null()) };
        if sync.is_null() {
            return Err("EGL 无法创建视频渲染同步对象".into());
        }
        let fd = unsafe {
            self.gl.flush();
            let fd = (self.dup_fence)(display, sync);
            (self.destroy_sync)(display, sync);
            fd
        };
        if fd < 0 {
            return Err("EGL 无法导出视频渲染同步文件".into());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

pub(super) struct SharedPool {
    pub(super) slots: Vec<Slot>,
    interop: Rc<Interop>,
    gbm: Device<File>,
    mirror: Option<Framebuffer>,
    pub(super) hdr: bool,
}

impl SharedPool {
    pub(super) fn new(
        display: &Display,
        gl: Rc<glow::Context>,
        render_node: File,
        hdr: bool,
    ) -> Result<Self, String> {
        let interop = Rc::new(Interop::new(display, gl)?);
        let gbm = Device::new(render_node).map_err(|error| format!("初始化 GBM 失败（{error}）"))?;
        let mut pool = Self {
            slots: Vec::with_capacity(POOL_SIZE),
            interop,
            gbm,
            mirror: None,
            hdr,
        };
        let probe = pool.allocate(super::super::DEFAULT_SIZE, false)?;
        unsafe {
            pool.interop
                .gl
                .bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(probe.fbo));
            pool.interop
                .gl
                .clear_buffer_f32_slice(glow::COLOR, 0, &[0., 0., 0., 1.]);
            pool.interop.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
        }
        pool.interop.fence()?;
        pool.slots.push(probe);
        Ok(pool)
    }

    fn allocate(&self, size: [u32; 2], ten_bit: bool) -> Result<Slot, String> {
        let modifier = Modifier::from(Buffer::MODIFIER);
        let bo = self
            .gbm
            .create_buffer_object_with_modifiers2::<()>(
                size[0],
                size[1],
                Buffer::format(ten_bit),
                std::iter::once(modifier),
                BufferObjectFlags::RENDERING,
            )
            .map_err(|error| format!("分配视频 DMA-BUF 失败（{error}）"))?;
        if bo.modifier() != modifier || bo.plane_count() != 1 {
            return Err("GBM 返回了不支持的视频缓冲布局".into());
        }
        let buffer = Buffer {
            ten_bit,
            fd: bo.fd().map_err(|error| format!("导出视频 DMA-BUF 失败（{error}）"))?,
            width: size[0],
            height: size[1],
            stride: bo.stride_for_plane(0),
            offset: bo.offset(0),
        };
        Slot::new(self.interop.clone(), buffer)
    }

    pub(super) fn trim(&mut self) {
        self.slots.retain(Slot::is_leased);
        self.mirror = None;
    }

    pub(super) fn render(
        &mut self,
        context: &super::RenderContext<'_>,
        size: [u32; 2],
        range: VideoRange,
        mirrored: bool,
    ) -> Result<Option<Arc<Frame>>, String> {
        let pq = range == VideoRange::Pq;
        if !mirrored {
            self.mirror = None;
        }
        let Some(index) = self.acquire(size, pq)? else {
            return Ok(None);
        };
        let slot = &mut self.slots[index];
        if mirrored {
            let mirror = match &mut self.mirror {
                Some(mirror) => mirror,
                None => self.mirror.insert(Framebuffer::new(self.interop.gl.clone())?),
            };
            mirror.resize(size, pq)?;
            super::draw(context, size, mirror.fbo, pq)?;
            mirror.flip_into(slot.fbo)?;
        } else {
            super::draw(context, size, slot.fbo, pq)?;
        }
        slot.publish(range).map(Some)
    }

    fn acquire(&mut self, size: [u32; 2], ten_bit: bool) -> Result<Option<usize>, String> {
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| !slot.is_leased() && slot.size() == size && slot.buffer.ten_bit == ten_bit)
        {
            return Ok(Some(index));
        }
        if let Some(index) = self.slots.iter().position(|slot| !slot.is_leased()) {
            self.slots[index] = self.allocate(size, ten_bit)?;
            return Ok(Some(index));
        }
        if self.slots.len() == POOL_SIZE {
            return Ok(None);
        }
        self.slots.push(self.allocate(size, ten_bit)?);
        Ok(Some(self.slots.len() - 1))
    }

    pub(super) fn import_failure(&self) -> Option<&str> {
        self.interop.import_feedback.failure()
    }

    pub(super) fn retire(&mut self) -> Result<(Framebuffer, Vec<Slot>), String> {
        let framebuffer = Framebuffer::new(self.interop.gl.clone())?;
        self.slots.retain(Slot::is_leased);
        Ok((framebuffer, std::mem::take(&mut self.slots)))
    }
}

pub(super) struct Slot {
    interop: Rc<Interop>,
    buffer: Arc<Buffer>,
    pub(super) fbo: glow::NativeFramebuffer,
    texture: glow::NativeTexture,
    lease: Weak<Frame>,
}

impl Slot {
    pub(super) fn capture(slots: &[Self], frame: &Frame) -> Result<BgraImage, String> {
        let slot = slots
            .iter()
            .find(|slot| ptr::eq(slot.lease.as_ptr(), frame))
            .ok_or("视频画面已经失效")?;
        let size = slot.size();
        let mut pixels = frame
            .readback(CAPTURE_TIMEOUT, || read_pixels(&slot.interop.gl, slot.fbo, size))
            .ok_or("等待共享视频帧超时")??;
        if frame.range == VideoRange::Pq {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let rgb = [pixel[2], pixel[1], pixel[0]].map(|n| f32::from(n) / 255.);
                pixel.copy_from_slice(&video_frame::pq_to_bgra(rgb));
            }
        }
        render_image(size, pixels, 0)
    }

    fn new(interop: Rc<Interop>, buffer: Buffer) -> Result<Self, String> {
        let modifier = Buffer::MODIFIER;
        let attributes = [
            egl::WIDTH,
            buffer.width as egl::Int,
            egl::HEIGHT,
            buffer.height as egl::Int,
            LINUX_DRM_FOURCC_EXT,
            Buffer::format(buffer.ten_bit) as egl::Int,
            DMA_BUF_PLANE0_FD_EXT,
            buffer.fd.as_raw_fd(),
            DMA_BUF_PLANE0_OFFSET_EXT,
            i32::try_from(buffer.offset).map_err(|_| "视频缓冲区偏移无效")?,
            DMA_BUF_PLANE0_PITCH_EXT,
            i32::try_from(buffer.stride).map_err(|_| "视频缓冲区行距无效")?,
            DMA_BUF_PLANE0_MODIFIER_LO_EXT,
            modifier as egl::Int,
            DMA_BUF_PLANE0_MODIFIER_HI_EXT,
            (modifier >> 32) as egl::Int,
            egl::NONE,
        ];
        let gl = &interop.gl;
        let (fbo, texture) = unsafe {
            let fbo = gl.create_framebuffer()?;
            let texture = gl.create_texture().inspect_err(|_| gl.delete_framebuffer(fbo))?;
            (fbo, texture)
        };
        let slot = Self {
            interop,
            buffer: Arc::new(buffer),
            fbo,
            texture,
            lease: Weak::new(),
        };
        let interop = &slot.interop;
        let display = interop.display.as_ptr();
        let image = unsafe {
            (interop.create_image)(
                display,
                egl::NO_CONTEXT,
                LINUX_DMA_BUF_EXT,
                ptr::null_mut(),
                attributes.as_ptr(),
            )
        };
        if image.is_null() {
            return Err("EGL 无法导入视频 DMA-BUF".into());
        }
        let gl = &interop.gl;
        let (status, error) = unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            (interop.bind_image)(glow::TEXTURE_2D, image);
            gl.bind_texture(glow::TEXTURE_2D, None);
            (interop.destroy_image)(display, image);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            (status, gl.get_error())
        };
        if status != glow::FRAMEBUFFER_COMPLETE || error != glow::NO_ERROR {
            return Err(format!("OpenGL 视频共享帧缓冲不可用（{status:#x}，{error:#x}）"));
        }
        Ok(slot)
    }

    fn size(&self) -> [u32; 2] {
        [self.buffer.width, self.buffer.height]
    }

    pub(super) fn is_leased(&self) -> bool {
        self.lease.strong_count() != 0
    }

    pub(super) fn publish(&mut self, range: VideoRange) -> Result<Arc<Frame>, String> {
        let mut frame = Frame::new(
            self.buffer.clone(),
            self.interop.fence()?,
            self.interop.import_feedback.clone(),
        );
        frame.range = range;
        let frame = Arc::new(frame);
        self.lease = Arc::downgrade(&frame);
        Ok(frame)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            self.interop.gl.delete_framebuffer(self.fbo);
            self.interop.gl.delete_texture(self.texture);
        }
    }
}
