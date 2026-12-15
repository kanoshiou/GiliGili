use std::{
    ffi::CString,
    ptr::{self, NonNull},
    sync::Arc,
};

use libmpv2::Mpv;
use libmpv2_sys as sys;

use super::{Wake, external_audio_selected};

const ATTACH_AUDIO: u64 = 1;

pub(super) struct AudioAdd<'mpv> {
    client: NonNull<sys::mpv_handle>,
    pending: bool,
    mpv: &'mpv Mpv,
    _wake: Arc<Wake>,
}

impl<'mpv> AudioAdd<'mpv> {
    pub(super) fn start(mpv: &'mpv Mpv, wake: &Arc<Wake>, url: &str) -> Option<Self> {
        let url = CString::new(url).ok()?;
        let client = NonNull::new(unsafe { sys::mpv_create_client(mpv.ctx.as_ptr(), ptr::null()) })?;
        let mut command = Self { client, pending: false, mpv, _wake: wake.clone() };
        unsafe {
            sys::mpv_set_wakeup_callback(client.as_ptr(), Some(Wake::on_events), wake.context());
        }
        let mut args = [c"audio-add".as_ptr(), url.as_ptr(), c"select".as_ptr(), ptr::null()];
        command.pending =
            unsafe { sys::mpv_command_async(client.as_ptr(), ATTACH_AUDIO, args.as_mut_ptr()) >= 0 };
        command.pending.then_some(command)
    }

    pub(super) fn poll(&mut self) -> Option<bool> {
        while self.pending {
            let event = unsafe { *sys::mpv_wait_event(self.client.as_ptr(), 0.0) };
            match event.event_id {
                sys::mpv_event_id_MPV_EVENT_NONE => return None,
                sys::mpv_event_id_MPV_EVENT_COMMAND_REPLY if event.reply_userdata == ATTACH_AUDIO => {
                    self.pending = false;
                    if event.error < 0 {
                        return Some(false);
                    }
                }
                _ => {}
            }
        }
        if !external_audio_selected(self.mpv) {
            return Some(false);
        }
        ["audio-params/samplerate", "audio-out-params/samplerate"]
            .into_iter()
            .all(|name| self.mpv.get_property::<i64>(name).is_ok_and(|rate| rate > 0))
            .then_some(true)
    }
}

impl Drop for AudioAdd<'_> {
    fn drop(&mut self) {
        unsafe {
            sys::mpv_set_wakeup_callback(self.client.as_ptr(), None, ptr::null_mut());
            if self.pending {
                sys::mpv_abort_async_command(self.client.as_ptr(), ATTACH_AUDIO);
            }
            sys::mpv_destroy(self.client.as_ptr());
        }
    }
}
