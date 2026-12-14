use std::{ffi::c_void, ptr, slice, sync::Arc};

use libmpv2::Mpv;
use libmpv2_sys as sys;
use media_core::playback::{BgraImage, Frame, SharedFrame};
use video_frame::{
    ImportFeedback,
    windows::{self as video, Slot, Target},
};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_9_3,
                D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
                D3D_FL9_1_REQ_TEXTURE2D_U_OR_V_DIMENSION, D3D_FL9_3_REQ_TEXTURE2D_U_OR_V_DIMENSION,
            },
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION, D3D11_SDK_VERSION,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
        },
    },
    core::{Error, Interface},
};

use super::{RenderContext, end_param, param, render_image};

const D3D11_INIT_PARAMS: sys::mpv_render_param_type = 21;
const D3D11_FBO: sys::mpv_render_param_type = 22;
const MAX_SLOTS: usize = 3;

#[repr(C)]
struct D3d11InitParams {
    device: *mut c_void,
}

#[repr(C)]
struct D3d11Fbo {
    texture: *mut c_void,
}

pub(super) struct D3d11Renderer<'mpv> {
    render: RenderContext<'mpv>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: Output,
    layout: Option<([u32; 2], i64, bool)>,
    pub(super) max_size: u32,
    redraw: bool,
}

enum Output {
    Shared(SharedOutput),
    Pixels(Option<PixelOutput>),
}

struct SharedOutput {
    target: Target,
    feedback: Arc<ImportFeedback>,
    slots: Vec<Arc<Slot>>,
}

struct PixelOutput {
    size: [u32; 2],
    texture: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

impl<'mpv> D3d11Renderer<'mpv> {
    pub(super) fn new(mpv: &'mpv Mpv, target: Option<&Target>) -> Result<Self, String> {
        let (device, context, output) = if let Some(target) = target {
            match create_device(Some(target)) {
                Ok((device, context)) => (
                    device,
                    context,
                    Output::Shared(SharedOutput {
                        target: target.clone(),
                        feedback: Arc::default(),
                        slots: Vec::new(),
                    }),
                ),
                Err(error) => {
                    eprintln!("D3D11 视频共享初始化失败（{error}）");
                    let (device, context) = create_device(None)?;
                    (device, context, Output::Pixels(None))
                }
            }
        } else {
            let (device, context) = create_device(None)?;
            (device, context, Output::Pixels(None))
        };
        let mut init = D3d11InitParams { device: device.as_raw() };
        let render = RenderContext::new(
            mpv,
            c"d3d11",
            &[param(D3D11_INIT_PARAMS, ptr::from_mut(&mut init).cast())],
        )?;
        let feature = unsafe { device.GetFeatureLevel() };
        let max_size = match feature.0 {
            feature if feature >= D3D_FEATURE_LEVEL_11_0.0 => D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION,
            feature if feature >= D3D_FEATURE_LEVEL_10_0.0 => 8192,
            feature if feature >= D3D_FEATURE_LEVEL_9_3.0 => D3D_FL9_3_REQ_TEXTURE2D_U_OR_V_DIMENSION,
            _ => D3D_FL9_1_REQ_TEXTURE2D_U_OR_V_DIMENSION,
        };
        Ok(Self {
            render,
            device,
            context,
            output,
            layout: None,
            max_size,
            redraw: false,
        })
    }

    pub(super) fn redraw(&mut self) {
        self.redraw = true;
    }

    pub(super) fn context_mut(&mut self) -> &mut RenderContext<'mpv> {
        &mut self.render
    }

    pub(super) fn trim(&mut self) {
        match &mut self.output {
            Output::Shared(shared) => shared.slots.retain(|slot| Arc::strong_count(slot) > 1),
            Output::Pixels(pixels) => *pixels = None,
        }
    }

    pub(super) fn frame(
        &mut self,
        size: [u32; 2],
        rotation: i64,
        mirrored: bool,
    ) -> Result<Option<Frame>, String> {
        let layout = (size, rotation, mirrored);
        if let Output::Shared(shared) = &self.output
            && let Some(reason) = shared.feedback.failure()
        {
            eprintln!("视频共享失败（{reason}），已切换到 D3D11 像素输出");
            self.output = Output::Pixels(None);
            self.redraw = true;
        }
        let has_frame = self.render.has_frame();
        if !has_frame && self.layout.is_none_or(|previous| previous == layout && !self.redraw) {
            return Ok(None);
        }

        if let Output::Shared(shared) = &mut self.output {
            let feedback = shared.feedback.clone();
            let frame = match shared.acquire(&self.device, size) {
                Ok(Some(slot)) => match Arc::get_mut(slot) {
                    Some(texture) => {
                        draw(&self.render, Some(texture.render_target()))?;
                        slot.publish(&self.context, feedback)
                            .map(|frame| Frame::Shared(SharedFrame::D3d11(Arc::new(frame))))
                    }
                    None => Err(Error::new(E_FAIL, "D3D11 渲染槽位仍在使用中")),
                },
                Ok(None) => {
                    if has_frame {
                        draw(&self.render, None)?;
                    }
                    self.redraw = true;
                    return Ok(None);
                }
                Err(error) => Err(error),
            };
            match frame {
                Ok(frame) => {
                    self.layout = Some(layout);
                    self.redraw = false;
                    return Ok(Some(frame));
                }
                Err(error) => {
                    eprintln!("视频共享失败（{error}），已切换到 D3D11 像素输出");
                    self.output = Output::Pixels(None);
                }
            }
        }

        let Output::Pixels(pixels) = &mut self.output else {
            return Err("D3D11 像素输出不可用".into());
        };
        if pixels.as_ref().is_none_or(|output| output.size != size) {
            *pixels = Some(PixelOutput {
                size,
                texture: video::create_texture(&self.device, &video::texture_desc(size))
                    .map_err(|error| error.to_string())?,
                staging: staging_texture(&self.device, size)?,
            });
        }
        let pixels = pixels.as_ref().ok_or("D3D11 像素输出不可用")?;
        draw(&self.render, Some(&pixels.texture))?;
        let image = read_pixels(&self.context, &pixels.texture, &pixels.staging, size)?;
        self.layout = Some(layout);
        self.redraw = false;
        Ok(Some(Frame::Pixels(image)))
    }

    pub(super) fn capture(&self, frame: &video::Frame) -> Result<BgraImage, String> {
        let texture = frame
            .producer_texture(&self.device)
            .map_err(|error| error.to_string())?;
        let size = frame.size();
        let staging = staging_texture(&self.device, size)?;
        read_pixels(&self.context, texture, &staging, size)
    }
}

impl SharedOutput {
    fn acquire(
        &mut self,
        device: &ID3D11Device,
        size: [u32; 2],
    ) -> windows::core::Result<Option<&mut Arc<Slot>>> {
        self.slots
            .retain(|slot| slot.size() == size || Arc::strong_count(slot) > 1);
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.size() == size && Arc::strong_count(slot) == 1)
        {
            return Ok(Some(&mut self.slots[index]));
        }
        if self.slots.len() == MAX_SLOTS {
            return Ok(None);
        }
        self.slots.push(Arc::new(Slot::new(device, &self.target, size)?));
        Ok(self.slots.last_mut())
    }
}

fn create_device(target: Option<&Target>) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let adapter = target
        .map(Target::adapter)
        .transpose()
        .map_err(|error| error.to_string())?;
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            driver,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|error| error.to_string())?;
    device.zip(context).ok_or_else(|| "D3D11 未返回渲染设备".into())
}

fn draw(render: &RenderContext<'_>, texture: Option<&ID3D11Texture2D>) -> Result<(), String> {
    let mut block = 0_i32;
    let mut skip = 1_i32;
    let mut fbo = D3d11Fbo {
        texture: texture.map_or(ptr::null_mut(), Interface::as_raw),
    };
    let output = if texture.is_some() {
        param(D3D11_FBO, ptr::from_mut(&mut fbo).cast())
    } else {
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_SKIP_RENDERING,
            ptr::from_mut(&mut skip).cast(),
        )
    };
    render.render(&mut [
        output,
        param(
            sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            ptr::from_mut(&mut block).cast(),
        ),
        end_param(),
    ])
}

fn staging_texture(device: &ID3D11Device, size: [u32; 2]) -> Result<ID3D11Texture2D, String> {
    let mut desc = video::texture_desc(size);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    video::create_texture(device, &desc).map_err(|error| error.to_string())
}

fn read_pixels(
    context: &ID3D11DeviceContext,
    source: &ID3D11Texture2D,
    staging: &ID3D11Texture2D,
    size: [u32; 2],
) -> Result<BgraImage, String> {
    let row_bytes = size[0] as usize * 4;
    let mut pixels = Vec::with_capacity(row_bytes * size[1] as usize);
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context.CopyResource(staging, source);
        context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .map_err(|error| error.to_string())?;
        let stride = map.RowPitch as usize;
        if map.pData.is_null() || stride < row_bytes {
            context.Unmap(staging, 0);
            return Err("D3D11 视频纹理数据无效".into());
        }
        for row in 0..size[1] as usize {
            let data = map.pData.cast::<u8>().add(row * stride);
            pixels.extend_from_slice(slice::from_raw_parts(data, row_bytes));
        }
        context.Unmap(staging, 0);
    }
    render_image(size, pixels, 0)
}
