#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::Monitor;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pressure {
    Normal,
    Elevated,
}

#[cfg(target_os = "macos")]
pub fn gpu_elevated(elevated: bool) -> bool {
    use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};

    let Some(device) = MTLCreateSystemDefaultDevice() else {
        return false;
    };
    let limit = device.recommendedMaxWorkingSetSize();
    let threshold = if elevated { 70 } else { 85 };
    limit != 0 && device.currentAllocatedSize() as u64 >= limit / 100 * threshold
}

#[cfg(any(target_os = "linux", windows))]
pub struct Monitor {
    events: async_channel::Receiver<Pressure>,
    _stop: Option<Stop>,
}

#[cfg(target_os = "linux")]
type Stop = std::os::unix::net::UnixStream;
#[cfg(windows)]
use windows::Stop;

#[cfg(any(target_os = "linux", windows))]
impl Monitor {
    pub fn start() -> Self {
        let (sender, events) = async_channel::unbounded();
        #[cfg(target_os = "linux")]
        let start = linux::start;
        #[cfg(windows)]
        let start = windows::start;
        let stop = start(sender)
            .map_err(|error| eprintln!("无法监听系统内存压力：{error}"))
            .ok();
        Self { events, _stop: stop }
    }

    pub async fn recv(&self) -> Result<Pressure, async_channel::RecvError> {
        self.events.recv().await
    }
}
