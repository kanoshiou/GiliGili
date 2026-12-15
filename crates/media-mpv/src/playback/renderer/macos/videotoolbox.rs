use std::{ffi::c_void, ptr::NonNull, sync::Arc};

use libmpv2_sys::mpv_render_context;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use video_frame::{
    ImportFeedback,
    macos::{Color, Frame, Hdr10, Matrix, Primaries, Range, Transfer},
};

use super::super::RenderContext;

#[repr(C)]
struct NativeFrame {
    buffer: *mut CVPixelBuffer,
    pts: f64,
    generation: u64,
    primaries: u32,
    transfer: u32,
    matrix: u32,
    range: u32,
    chroma_x: f32,
    chroma_y: f32,
    mastering_primaries: [f32; 8],
    min_luma: f32,
    max_luma: f32,
    max_cll: f32,
    max_fall: f32,
}

type Sink = unsafe extern "C" fn(*mut c_void, *const NativeFrame) -> bool;
type Render = unsafe extern "C" fn(*mut mpv_render_context, Sink, *mut c_void) -> i32;

pub(super) struct VideoToolbox {
    render: Render,
    pub(super) feedback: Arc<ImportFeedback>,
}

impl VideoToolbox {
    pub(super) fn load() -> Option<Self> {
        let library = libmpv2_sys::library()?;
        let render = unsafe {
            *library
                .get::<Render>(crate::playback::library::VIDEO_TOOLBOX.to_bytes_with_nul())
                .ok()?
        };
        Some(Self { render, feedback: Arc::default() })
    }

    pub(super) fn import_failed(&self) -> bool {
        self.feedback.failure().is_some()
    }

    pub(super) fn frame(&self, context: &RenderContext<'_>) -> Option<Arc<Frame>> {
        let mut request = Request { feedback: &self.feedback, frame: None };
        let target = context.next_target();
        let result =
            unsafe { (self.render)(context.context.as_ptr(), receive_frame, (&raw mut request).cast()) };
        if result != 1 {
            return None;
        }
        context.target.set(target);
        request.frame
    }
}

struct Request<'a> {
    feedback: &'a Arc<ImportFeedback>,
    frame: Option<Arc<Frame>>,
}

unsafe extern "C" fn receive_frame(request: *mut c_void, frame: *const NativeFrame) -> bool {
    let request = unsafe { &mut *request.cast::<Request<'_>>() };
    let frame = unsafe { &*frame };
    if !frame.pts.is_finite() || frame.pts <= i64::MIN as f64 {
        return false;
    }
    let Some(buffer) = NonNull::new(frame.buffer) else {
        return false;
    };
    let Some(color) = frame.color() else {
        return false;
    };
    let buffer = unsafe { CFRetained::retain(buffer) };
    request.frame = Frame::new_yuv(buffer, color, frame.pts, frame.generation, request.feedback.clone())
        .map(Arc::new);
    request.frame.is_some()
}

impl NativeFrame {
    fn color(&self) -> Option<Color> {
        if ![self.chroma_x, self.chroma_y]
            .into_iter()
            .all(|offset| (-0.5..=0.5).contains(&offset))
        {
            return None;
        }
        let primaries = match self.primaries {
            1 => Primaries::Bt709,
            2 => Primaries::Bt2020,
            3 => Primaries::Bt601_525,
            4 => Primaries::Bt601_625,
            _ => return None,
        };
        let transfer = match self.transfer {
            1 => Transfer::Bt1886,
            2 => Transfer::Pq,
            3 => Transfer::Srgb,
            4 => Transfer::Gamma22,
            _ => return None,
        };
        let matrix = match self.matrix {
            1 => Matrix::Bt709,
            2 => Matrix::Bt2020,
            3 => Matrix::Bt601,
            _ => return None,
        };
        if transfer == Transfer::Pq && (matrix != Matrix::Bt2020 || primaries != Primaries::Bt2020) {
            return None;
        }
        let range = match self.range {
            1 => Range::Limited,
            2 => Range::Full,
            _ => return None,
        };
        Some(Color {
            primaries,
            transfer,
            matrix,
            range,
            chroma_offset: [self.chroma_x, self.chroma_y],
            hdr: Hdr10 {
                mastering_primaries: self.mastering_primaries,
                min_luma: self.min_luma,
                max_luma: self.max_luma,
                max_cll: self.max_cll,
                max_fall: self.max_fall,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::VideoToolbox;

    #[test]
    fn stock_library_preserves_the_render_api_without_the_extension() {
        crate::playback::load_library().unwrap();
        assert_ne!(unsafe { libmpv2_sys::mpv_client_api_version() }, 0);
        if std::env::var_os("GILIGILI_TEST_STOCK_LIBMPV").is_some() {
            assert!(VideoToolbox::load().is_none());
        }
    }
}
