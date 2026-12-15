use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub struct StartupTrace {
    attempt: u64,
    started: Instant,
}

#[derive(Clone, Copy, Debug)]
pub enum StartupStage {
    Begin,
    DetailRequested,
    DetailResolved,
    DetailFailed,
    CatalogRequested,
    CatalogResolved,
    CatalogFailed,
    CatalogReused,
    ResumeResolved,
    MediaReceived,
    BackendStarted,
    WorkerReused,
    WorkerStarted,
    MpvConfigStarted,
    MpvConfigured,
    RendererReady,
    CandidateStarted,
    LoadfileSent,
    MpvFileLoaded,
    FirstFrameProduced,
    AudioFallbackStarted,
    AudioFallbackAttached,
    AudioFallbackFailed,
    FirstFrameReleased,
    AudioReady,
    CandidateFailed,
    RendererFallbackReady,
    FirstFrameReceived,
    FirstFramePaintPass,
    PlaybackFailed,
    PlaybackCancelled,
}

impl StartupTrace {
    pub fn begin() -> Option<Self> {
        if env::var_os("GILIGILI_TRACE_STARTUP").as_deref() != Some(OsStr::new("1")) {
            return None;
        }
        let trace = Self {
            attempt: NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed),
            started: Instant::now(),
        };
        trace.mark(StartupStage::Begin);
        Some(trace)
    }

    pub fn mark(self, stage: StartupStage) {
        let attempt = self.attempt;
        let elapsed_us = self.started.elapsed().as_micros();
        let _ = writeln!(
            io::stderr().lock(),
            "giligili.startup attempt={attempt} stage={stage:?} elapsed_us={elapsed_us}"
        );
    }
}
