use async_channel::{Receiver, RecvError};
use block2::RcBlock;
use dispatch2::dispatch_source_memorypressure_flags_t as Flags;
use dispatch2::{_dispatch_source_type_memorypressure, DispatchObject, DispatchRetained, DispatchSource};

const NORMAL: usize = Flags::DISPATCH_MEMORYPRESSURE_NORMAL.0 as usize;
const ELEVATED: usize =
    (Flags::DISPATCH_MEMORYPRESSURE_WARN.0 | Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0) as usize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pressure {
    Normal,
    Elevated,
}

impl Pressure {
    fn from_flags(flags: usize) -> Option<Self> {
        if flags & ELEVATED != 0 {
            Some(Self::Elevated)
        } else if flags & NORMAL != 0 {
            Some(Self::Normal)
        } else {
            None
        }
    }
}

pub fn gpu_elevated(elevated: bool) -> bool {
    use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};

    let Some(device) = MTLCreateSystemDefaultDevice() else {
        return false;
    };
    let limit = device.recommendedMaxWorkingSetSize();
    let threshold = if elevated { 70 } else { 85 };
    limit != 0 && device.currentAllocatedSize() as u64 >= limit / 100 * threshold
}

pub struct Monitor {
    source: DispatchRetained<DispatchSource>,
    events: Receiver<Pressure>,
}

impl Monitor {
    pub fn start() -> Self {
        let (sender, events) = async_channel::unbounded();
        let source = unsafe {
            DispatchSource::new(
                (&raw const _dispatch_source_type_memorypressure).cast_mut(),
                0,
                NORMAL | ELEVATED,
                None,
            )
        };
        let active_source = &raw const *source;
        let handler = RcBlock::new(move || {
            let flags = unsafe { (*active_source).data() };
            if let Some(pressure) = Pressure::from_flags(flags) {
                let _ = sender.try_send(pressure);
            }
        });
        unsafe { source.set_event_handler_with_block(RcBlock::as_ptr(&handler)) };
        source.activate();
        Self { source, events }
    }

    pub async fn recv(&self) -> Result<Pressure, RecvError> {
        self.events.recv().await
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.source.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_includes_warning_and_critical() {
        assert_eq!(Pressure::from_flags(NORMAL), Some(Pressure::Normal));
        assert_eq!(
            Pressure::from_flags(Flags::DISPATCH_MEMORYPRESSURE_WARN.0 as usize),
            Some(Pressure::Elevated)
        );
        assert_eq!(
            Pressure::from_flags(Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0 as usize),
            Some(Pressure::Elevated)
        );
        assert_eq!(Pressure::from_flags(0), None);
    }

    #[test]
    fn elevated_pressure_wins_for_combined_flags() {
        assert_eq!(Pressure::from_flags(NORMAL | ELEVATED), Some(Pressure::Elevated));
    }

    #[test]
    fn native_source_can_start_and_stop() {
        drop(Monitor::start());
    }
}
