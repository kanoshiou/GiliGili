use std::{ffi::CString, ptr, time::Duration};

use libmpv2::Mpv;
use libmpv2_sys as sys;
use media_core::source::MediaCandidate;

pub(super) fn replace(
    mpv: &Mpv,
    candidate: &MediaCandidate,
    start: Option<Duration>,
) -> libmpv2::Result<()> {
    let mut options = Vec::new();
    if candidate
        .url
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("http"))
        && std::env::var_os("http_proxy").is_none_or(|value| value.is_empty())
        && std::env::var_os("REQUEST_METHOD").is_none()
        && let Ok(proxy) = std::env::var("HTTP_PROXY")
        && !proxy.is_empty()
    {
        options.push(format!("http-proxy=%{}%{proxy}", proxy.len()));
    }
    if let Some(audio) = &candidate.audio {
        let url = &audio.primary;
        options.push(format!("audio-files-append=%{}%{url}", url.len()));
    }
    if let Some(start) = start {
        options.push(format!("start={}", start.as_secs_f64()));
    }
    let url = CString::new(candidate.url.as_str())?;
    let options = CString::new(options.join(","))?;
    let args = [
        (c"name", c"loadfile"),
        (c"url", url.as_c_str()),
        (c"flags", c"replace"),
        (c"options", options.as_c_str()),
    ];
    let mut keys = args.map(|(key, _)| key.as_ptr().cast_mut());
    let mut values = args.map(|(_, value)| sys::mpv_node {
        u: sys::mpv_node__bindgen_ty_1 { string: value.as_ptr().cast_mut() },
        format: sys::mpv_format_MPV_FORMAT_STRING,
    });
    let mut list = sys::mpv_node_list {
        num: args.len() as i32,
        keys: keys.as_mut_ptr(),
        values: values.as_mut_ptr(),
    };
    let mut command = sys::mpv_node {
        u: sys::mpv_node__bindgen_ty_1 { list: &mut list },
        format: sys::mpv_format_MPV_FORMAT_NODE_MAP,
    };
    let result = unsafe { sys::mpv_command_node(mpv.ctx.as_ptr(), &mut command, ptr::null_mut()) };
    if result < 0 {
        return Err(libmpv2::Error::Raw(result));
    }
    Ok(())
}
