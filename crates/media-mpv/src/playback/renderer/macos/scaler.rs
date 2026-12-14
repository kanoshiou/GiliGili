use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
};

use media_core::playback::EnhancementState;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetPixelFormatType, kCVReturnWouldExceedAllocationThreshold,
};
use video_frame::{ImportFeedback, macos::Frame};

use crate::playback::wake::Wake;

unsafe extern "C" {
    fn gg_scaler_create(
        width: u32,
        height: u32,
        format: u32,
        preferred: u32,
        capacity: u32,
        status: *mut i32,
    ) -> *mut c_void;
    fn gg_scaler_process(
        handle: *mut c_void,
        input: *const CVPixelBuffer,
        pts: f64,
        output: *mut *mut CVPixelBuffer,
    ) -> i32;
    fn gg_scaler_destroy(handle: *mut c_void);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Config {
    size: [u32; 2],
    format: u32,
    preferred: u32,
}

impl Config {
    pub(super) fn new(frame: &Frame, target: [u32; 2]) -> Self {
        let size = frame.size();
        let preferred = if size.into_iter().zip(target).all(|(s, t)| t > s.saturating_mul(3)) {
            4
        } else {
            2
        };
        Self {
            size,
            format: CVPixelBufferGetPixelFormatType(frame.image_buffer()),
            preferred,
        }
    }
}

struct Session(NonNull<c_void>);

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { gg_scaler_destroy(self.0.as_ptr()) };
    }
}

impl Session {
    fn start(config: Config) -> Result<Option<Self>, String> {
        let [w, h] = config.size;
        let mut status = 0;
        let ptr = unsafe {
            gg_scaler_create(w, h, config.format, config.preferred, super::POOL_CAPACITY, &mut status)
        };
        if status != 0 {
            return Err(format!("Apple 低延迟超分启动失败（{status}）"));
        }
        Ok(NonNull::new(ptr).map(Self))
    }

    fn process(
        &mut self,
        source: &Frame,
        feedback: &Arc<ImportFeedback>,
    ) -> Result<Option<Arc<Frame>>, String> {
        let yuv = source.yuv().ok_or("超分输入缺少 YUV 参数")?;
        let mut output = ptr::null_mut();
        let status = unsafe {
            gg_scaler_process(self.0.as_ptr(), &**source.image_buffer(), yuv.pts, &mut output)
        };
        if status == kCVReturnWouldExceedAllocationThreshold {
            return Ok(None);
        }
        let ptr = NonNull::new(output)
            .filter(|_| status == 0)
            .ok_or_else(|| format!("Apple 低延迟超分处理失败（{status}）"))?;
        let buffer = unsafe { CFRetained::from_raw(ptr) };
        let frame = Frame::new_yuv(buffer, yuv.color, yuv.pts, yuv.generation, feedback.clone())
            .ok_or("Apple 低延迟超分输出格式无效")?;
        Ok(Some(Arc::new(frame)))
    }
}

pub(super) enum Event {
    Ready,
    Unavailable,
    Output(Option<Arc<Frame>>),
    Failed(String),
}

pub(super) struct Scaler {
    pub(super) config: Config,
    pub(super) state: EnhancementState,
    pub(super) pending: bool,
    jobs: SyncSender<Arc<Frame>>,
    events: Receiver<Event>,
}

impl Scaler {
    pub(super) fn new(
        config: Config,
        feedback: Arc<ImportFeedback>,
        wake: Arc<Wake>,
    ) -> Result<Self, String> {
        let (jobs, requests) = mpsc::sync_channel::<Arc<Frame>>(1);
        let (results, events) = mpsc::channel();
        thread::Builder::new()
            .name("apple-super-resolution".into())
            .spawn(move || {
                let send = |event| {
                    if results.send(event).is_err() {
                        return false;
                    }
                    wake.request_render();
                    true
                };
                let mut session = match autoreleasepool(|_| Session::start(config)) {
                    Ok(Some(session)) => session,
                    Ok(None) => {
                        send(Event::Unavailable);
                        return;
                    }
                    Err(error) => {
                        send(Event::Failed(error));
                        return;
                    }
                };
                if !send(Event::Ready) {
                    autoreleasepool(|_| drop(session));
                    return;
                }
                for source in requests {
                    let result = autoreleasepool(|_| session.process(&source, &feedback));
                    match result {
                        Ok(output) => {
                            if !send(Event::Output(output)) {
                                break;
                            }
                        }
                        Err(error) => {
                            send(Event::Failed(error));
                            break;
                        }
                    }
                }
                autoreleasepool(|_| drop(session));
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            config,
            state: EnhancementState::Pending,
            pending: false,
            jobs,
            events,
        })
    }

    pub(super) fn submit(&mut self, frame: Arc<Frame>) -> Result<(), String> {
        self.jobs.try_send(frame).map_err(|_| "Apple 低延迟超分队列不可用")?;
        self.pending = true;
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Option<Event> {
        if self.state == EnhancementState::Unavailable {
            return None;
        }
        match self.events.try_recv() {
            Ok(event) => {
                self.pending = false;
                self.state = match &event {
                    Event::Ready | Event::Output(_) => EnhancementState::Submitted,
                    Event::Unavailable => EnhancementState::Unavailable,
                    Event::Failed(_) => EnhancementState::Failed,
                };
                Some(event)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Event::Failed("Apple 低延迟超分线程已退出".into())),
        }
    }
}
