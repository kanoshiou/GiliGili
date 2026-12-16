use super::Macos;
use objc2_core_foundation::CGRect;
use crate::{
    metrics::ProcessIdentity,
    platform::{Display, WindowObserver},
};
use anyhow::{Result, anyhow};
use std::ffi::c_void;

type CfRef = *const c_void;

const ON_SCREEN_ONLY: u32 = 1;
const EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const CF_NUMBER_SINT32: isize = 3;
pub const MIN_WINDOW_WIDTH: f64 = 320.0;
pub const MIN_WINDOW_HEIGHT: f64 = 200.0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CfRef;
    fn CGRectMakeWithDictionaryRepresentation(dictionary: CfRef, rect: *mut CGRect) -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> CfRef;
    fn CGDisplayModeGetWidth(mode: CfRef) -> usize;
    fn CGDisplayModeGetHeight(mode: CfRef) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: CfRef) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: CfRef) -> usize;
    fn CGDisplayModeGetRefreshRate(mode: CfRef) -> f64;
    static kCGWindowNumber: CfRef;
    static kCGWindowOwnerPID: CfRef;
    static kCGWindowLayer: CfRef;
    static kCGWindowBounds: CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: CfRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
    fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    fn CFNumberGetValue(number: CfRef, kind: isize, value: *mut c_void) -> bool;
    fn CFRelease(value: CfRef);
}

struct OwnedCf(CfRef);

impl OwnedCf {
    fn from_created(value: CfRef) -> Option<Self> {
        if value.is_null() { None } else { Some(Self(value)) }
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl WindowObserver for Macos {
    fn verify_window_session(&self) -> Result<()> {
        window_list().map(|_| ())
    }

    fn has_main_window(&self, members: &[ProcessIdentity]) -> Result<bool> {
        self.has_window_at_level(members, 0)
    }
}

impl Macos {
    pub fn has_perf_window(&self, members: &[ProcessIdentity]) -> Result<bool> {
        self.has_window_at_level(members, objc2_app_kit::NSFloatingWindowLevel as i32)
    }

    fn has_window_at_level(&self, members: &[ProcessIdentity], level: i32) -> Result<bool> {
        if members.is_empty() {
            return Ok(false);
        }
        Ok(windows_at_level(level, |pid| members.iter().any(|m| m.pid == pid))?
            .into_iter()
            .any(|(pid, _, _)| {
                members.iter().any(|process| {
                    process.pid == pid && super::processes::identity(pid) == Some(*process)
                })
            }))
    }
}

pub(super) fn visible_windows(accept: impl Fn(i32) -> bool) -> Result<Vec<(i32, u32, CGRect)>> {
    windows_at_level(0, accept)
}

fn windows_at_level(level: i32, accept: impl Fn(i32) -> bool) -> Result<Vec<(i32, u32, CGRect)>> {
    let windows = window_list()?;
    let mut result = Vec::new();
    for i in 0..unsafe { CFArrayGetCount(windows.0) } {
        let window = unsafe { CFArrayGetValueAtIndex(windows.0, i) };
        let Some(pid) = integer(window, unsafe { kCGWindowOwnerPID }) else {
            continue;
        };
        if !accept(pid) || integer(window, unsafe { kCGWindowLayer }) != Some(level) {
            continue;
        }
        let Some(id) = integer(window, unsafe { kCGWindowNumber }).and_then(|id| u32::try_from(id).ok())
        else {
            continue;
        };
        let bounds = unsafe { CFDictionaryGetValue(window, kCGWindowBounds) };
        let mut rect = CGRect::default();
        if !bounds.is_null()
            && unsafe { CGRectMakeWithDictionaryRepresentation(bounds, &mut rect) }
            && rect.size.width >= MIN_WINDOW_WIDTH
            && rect.size.height >= MIN_WINDOW_HEIGHT
        {
            result.push((pid, id, rect));
        }
    }
    Ok(result)
}

fn window_list() -> Result<OwnedCf> {
    let result = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS, 0) };
    OwnedCf::from_created(result).ok_or_else(|| {
        anyhow!("CoreGraphics window list unavailable; run from a logged-in macOS desktop session")
    })
}

fn integer(window: CfRef, key: CfRef) -> Option<i32> {
    let value = unsafe { CFDictionaryGetValue(window, key) };
    if value.is_null() {
        return None;
    }
    let mut result = 0i32;
    unsafe { CFNumberGetValue(value, CF_NUMBER_SINT32, (&mut result as *mut i32).cast()) }
        .then_some(result)
}

pub fn screen_capture_access() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn primary_display(fallback_hz: Option<f64>) -> Option<Display> {
    let mode = OwnedCf::from_created(unsafe { CGDisplayCopyDisplayMode(CGMainDisplayID()) })?;
    let logical_width = unsafe { CGDisplayModeGetWidth(mode.0) };
    let logical_height = unsafe { CGDisplayModeGetHeight(mode.0) };
    let width_px = unsafe { CGDisplayModeGetPixelWidth(mode.0) };
    let height_px = unsafe { CGDisplayModeGetPixelHeight(mode.0) };
    if logical_width == 0 || logical_height == 0 {
        return None;
    }
    let rate = unsafe { CGDisplayModeGetRefreshRate(mode.0) };
    Some(Display {
        width_px,
        height_px,
        logical_width,
        logical_height,
        scale: width_px as f64 / logical_width as f64,
        refresh_hz: if rate > 0.0 { Some(rate) } else { fallback_hz },
    })
}
