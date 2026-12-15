use std::ptr;

use libmpv2::Mpv;
use libmpv2_sys as sys;
use media_core::playback::BgraImage;

use super::renderer::{RenderContext, end_param, param, render_image};

const ALIGNMENT: usize = 64;

pub struct SoftwareRenderer<'mpv> {
    context: RenderContext<'mpv>,
    layout: Option<([u32; 2], i64, bool)>,
    redraw: bool,
}

impl<'mpv> SoftwareRenderer<'mpv> {
    pub fn new(mpv: &'mpv Mpv) -> Result<Self, String> {
        Ok(Self {
            context: RenderContext::new(mpv, c"sw", &[])?,
            layout: None,
            redraw: false,
        })
    }

    pub(super) fn context_mut(&mut self) -> &mut RenderContext<'mpv> {
        &mut self.context
    }

    pub(super) fn redraw(&mut self) {
        self.redraw = true;
    }

    pub fn frame(
        &mut self,
        size: [u32; 2],
        rotation: i64,
        mirrored: bool,
    ) -> Result<Option<BgraImage>, String> {
        let layout = (size, rotation, mirrored);
        if !self.context.has_frame()
            && !self.redraw
            && self.layout.is_none_or(|previous| previous == layout)
        {
            return Ok(None);
        }

        let row_bytes = size[0] as usize * 4;
        let mut stride = row_bytes.next_multiple_of(ALIGNMENT);
        let frame_bytes = stride * size[1] as usize;
        let mut bytes = vec![0_u8; frame_bytes + ALIGNMENT - 1];
        let offset = bytes.as_ptr().align_offset(ALIGNMENT);
        let mut mpv_size = size.map(|side| side as i32);
        let mut block = 0_i32;
        self.context.render(&mut [
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
                mpv_size.as_mut_ptr().cast(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
                c"bgr0".as_ptr().cast_mut().cast(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE,
                ptr::from_mut(&mut stride).cast(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER,
                bytes[offset..].as_mut_ptr().cast(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                ptr::from_mut(&mut block).cast(),
            ),
            end_param(),
        ])?;
        let len = row_bytes * size[1] as usize;
        if row_bytes == stride {
            if offset != 0 {
                bytes.copy_within(offset..offset + len, 0);
            }
        } else {
            for row in 0..size[1] as usize {
                let source = offset + row * stride;
                bytes.copy_within(source..source + row_bytes, row * row_bytes);
            }
        }
        bytes.truncate(len);
        self.layout = Some(layout);
        self.redraw = false;
        render_image(size, bytes, rotation).map(Some)
    }
}
