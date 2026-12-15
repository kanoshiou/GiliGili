use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    ptr, thread,
};

use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::{
        Memory::{
            CreateMemoryResourceNotification, HighMemoryResourceNotification,
            LowMemoryResourceNotification,
        },
        Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    },
};

use super::Pressure;

pub(super) struct Stop(OwnedHandle);

impl Drop for Stop {
    fn drop(&mut self) {
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
}

fn owned(handle: RawHandle) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) fn start(sender: async_channel::Sender<Pressure>) -> io::Result<Stop> {
    let stop = Stop(owned(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })?);
    let shutdown = stop.0.try_clone()?;
    let low = owned(unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification) })?;
    let high = owned(unsafe { CreateMemoryResourceNotification(HighMemoryResourceNotification) })?;
    thread::Builder::new().name("memory-pressure".into()).spawn(move || {
        for (signal, change) in [(&low, Pressure::Elevated), (&high, Pressure::Normal)]
            .into_iter()
            .cycle()
        {
            let handles = [shutdown.as_raw_handle(), signal.as_raw_handle()];
            let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if result != WAIT_OBJECT_0 + 1 || sender.try_send(change).is_err() {
                break;
            }
        }
    })?;
    Ok(stop)
}
