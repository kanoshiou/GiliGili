use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, Thread},
    time::Instant,
};

use libmpv2::Mpv;
use libmpv2_sys as sys;
use media_core::playback::Command;

pub(super) struct Wake {
    worker: Thread,
    events: AtomicBool,
    render: AtomicBool,
}

impl Wake {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            worker: thread::current(),
            events: AtomicBool::default(),
            render: AtomicBool::default(),
        })
    }

    pub(super) fn request_events(&self) {
        self.notify(&self.events);
    }

    pub(super) fn take_events(&self) -> bool {
        self.events.swap(false, Ordering::AcqRel)
    }

    pub(super) fn request_render(&self) {
        self.notify(&self.render);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn render_pending(&self) -> bool {
        self.render.load(Ordering::Acquire)
    }

    pub(super) fn take_render(&self) -> bool {
        self.render.swap(false, Ordering::AcqRel)
    }

    pub(super) fn wait(
        &self,
        commands: &mpsc::Receiver<Command>,
        deadline: Option<Instant>,
        needs_maintenance: impl Fn() -> bool,
    ) -> Result<Option<Command>, mpsc::RecvError> {
        loop {
            match commands.try_recv() {
                Ok(command) => return Ok(Some(command)),
                Err(mpsc::TryRecvError::Disconnected) => return Err(mpsc::RecvError),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if needs_maintenance()
                || (deadline.is_none() || cfg!(target_os = "macos"))
                    && (self.events.load(Ordering::Acquire) || self.render.load(Ordering::Acquire))
            {
                return Ok(None);
            }
            if let Some(deadline) = deadline {
                let delay = deadline.saturating_duration_since(Instant::now());
                if delay.is_zero() {
                    return Ok(None);
                }
                thread::park_timeout(delay);
            } else {
                thread::park();
            }
        }
    }

    fn notify(&self, ready: &AtomicBool) {
        if !ready.swap(true, Ordering::Release) {
            self.worker.unpark();
        }
    }

    pub(super) fn context(self: &Arc<Self>) -> *mut c_void {
        Arc::as_ptr(self).cast_mut().cast()
    }

    pub(super) unsafe extern "C" fn on_render(context: *mut c_void) {
        let wake = unsafe { &*context.cast::<Self>() };
        wake.request_render();
    }

    unsafe extern "C" fn on_events(context: *mut c_void) {
        let wake = unsafe { &*context.cast::<Self>() };
        wake.request_events();
    }
}

pub(super) struct ClientWake<'mpv> {
    mpv: &'mpv Mpv,
    _wake: Arc<Wake>,
}

impl<'mpv> ClientWake<'mpv> {
    pub(super) fn new(mpv: &'mpv Mpv, wake: Arc<Wake>) -> Self {
        unsafe {
            sys::mpv_set_wakeup_callback(mpv.ctx.as_ptr(), Some(Wake::on_events), wake.context());
        }
        Self { mpv, _wake: wake }
    }
}

impl Drop for ClientWake<'_> {
    fn drop(&mut self) {
        unsafe { sys::mpv_set_wakeup_callback(self.mpv.ctx.as_ptr(), None, ptr::null_mut()) };
    }
}
