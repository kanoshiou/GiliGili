use super::*;
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::Mutex,
};
use libmpv2::Mpv;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{CVPixelBuffer, CVPixelBufferGetWidth, CVPixelBufferGetHeight};
use media_core::playback::{
    HardwareDecoder,
    interpolation::{classify, Components, ComponentAction},
};

type Callback = unsafe extern "C" fn(
    *mut c_void,
    *mut CVPixelBuffer,
    f64,
    *mut CVPixelBuffer,
    f64,
) -> *mut CVPixelBuffer;
type Register = unsafe extern "C" fn(*mut libmpv2_sys::mpv_handle, *mut c_void, Option<Callback>);

unsafe extern "C" {
    fn gg_interpolation_supported() -> bool;
    fn gg_interpolation_create(input: *const CVPixelBuffer, high: bool) -> *mut c_void;
    fn gg_interpolation_destroy(session: *mut c_void);
    fn gg_interpolation_difference(
        a: *const CVPixelBuffer,
        b: *const CVPixelBuffer,
        changes: *mut f32,
    ) -> f32;
    fn gg_interpolation_process(
        session: *mut c_void,
        previous: *const CVPixelBuffer,
        current: *const CVPixelBuffer,
        start: f64,
        end: f64,
        midpoint: f64,
        output: *mut *mut CVPixelBuffer,
    ) -> i32;
}

struct Surface(CFRetained<CVPixelBuffer>);
unsafe impl Send for Surface {}

#[derive(Default)]
struct Apple {
    session: Option<NonNull<c_void>>,
    config: Option<(usize, usize, Quality)>,
}

impl Drop for Apple {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            unsafe { gg_interpolation_destroy(session.as_ptr()) }
        }
    }
}

impl Generator for Apple {
    type Image = Surface;

    fn generate(&mut self, pair: Pair<Surface>) -> Output<Surface> {
        let a = &*pair.previous.0;
        let b = &*pair.current.0;
        let config = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b), pair.quality);
        if self.config != Some(config) {
            *self = Self::default();
            self.session =
                NonNull::new(unsafe { gg_interpolation_create(b, pair.quality == Quality::High) });
            self.config = Some(config);
        }
        let session = self.session.ok_or(State::Unsupported)?;
        let mut changed = 0.;
        let diff = unsafe { gg_interpolation_difference(a, b, &mut changed) };
        if diff < 0. {
            return Err(State::Unsupported);
        }
        let state = classify(diff, changed);
        if state != State::Active {
            return Ok((pair.previous, state));
        }
        let mut output = ptr::null_mut();
        let status = unsafe {
            gg_interpolation_process(
                session.as_ptr(),
                a,
                b,
                pair.pts[0],
                pair.pts[1],
                pair.timing.midpoint,
                &mut output,
            )
        };
        if status != 0 {
            eprintln!("VideoToolbox 插帧失败（{status}）");
            return Err(State::Failed);
        }
        let buffer = NonNull::new(output).ok_or(State::Failed)?;
        Ok((Surface(unsafe { CFRetained::from_raw(buffer) }), State::Active))
    }
}

unsafe extern "C" fn generate(
    context: *mut c_void,
    a: *mut CVPixelBuffer,
    start: f64,
    b: *mut CVPixelBuffer,
    end: f64,
) -> *mut CVPixelBuffer {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let pipeline = unsafe { &*context.cast::<Mutex<Pipeline<Apple>>>() };
        let mut pipeline = pipeline.lock().ok()?;
        let retain = |buffer| Some(Surface(unsafe { CFRetained::retain(NonNull::new(buffer)?) }));
        let output = pipeline.generate(retain(a)?, retain(b)?, [start, end], Duration::MAX)?;
        Some(CFRetained::into_raw(output.0).as_ptr())
    }));
    result.ok().flatten().unwrap_or(ptr::null_mut())
}

pub(in crate::playback) struct Session<'a> {
    mpv: &'a Mpv,
    register: Option<Register>,
    pipeline: Box<Mutex<Pipeline<Apple>>>,
    active: bool,
    pub(in crate::playback) prefs: Interpolation,
}

impl<'a> Session<'a> {
    pub(in crate::playback) fn new(mpv: &'a Mpv, prefs: Interpolation) -> Self {
        let register = registration();
        Self {
            mpv,
            register,
            pipeline: Box::default(),
            active: false,
            prefs,
        }
    }

    pub(in crate::playback) fn reset(&mut self) {
        *self.pipeline.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Pipeline::default();
    }

    pub(in crate::playback) fn update(
        &mut self,
        video: Option<&VideoStreamInfo>,
        speed: f64,
        playing: bool,
        stats: &PlaybackStats,
    ) -> Report {
        let decoder = video.and_then(|video| video.hardware_decoder.as_ref());
        let available = self.prefs.enabled
            && self.prefs.engine.resolve() == Engine::VideoToolbox
            && self.register.is_some()
            && supported()
            && matches!(decoder,Some(HardwareDecoder::Hardware(name)) if name=="videotoolbox");
        let (report, active) = {
            let mut pipeline = self.pipeline.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let report = pipeline.update(self.prefs, video, speed, playing, stats, available);
            (report, pipeline.fps.is_some())
        };
        if active != self.active
            && let Some(register) = self.register
        {
            unsafe {
                register(
                    self.mpv.ctx.as_ptr(),
                    ptr::from_ref(&*self.pipeline).cast_mut().cast(),
                    active.then_some(generate),
                )
            };
            self.active = active;
        }
        report
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.active
            && let Some(register) = self.register
        {
            unsafe { register(self.mpv.ctx.as_ptr(), ptr::null_mut(), None) };
        }
    }
}

fn registration() -> Option<Register> {
    libmpv2_sys::library().and_then(|library| unsafe {
        library
            .get::<Register>(c"mpv_giligili_interpolate_v1".to_bytes_with_nul())
            .ok()
            .map(|symbol| *symbol)
    })
}

fn supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| unsafe { gg_interpolation_supported() })
}

pub(in crate::playback) fn components(
    _: ComponentAction,
    _: Option<&crate::playback::ComponentDownload>,
) -> Result<Components, String> {
    Ok(Components {
        native: supported() && crate::playback::load_library().is_ok() && registration().is_some(),
        ..Default::default()
    })
}
