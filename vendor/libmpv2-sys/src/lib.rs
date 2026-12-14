#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case)]

use std::io;

macro_rules! mpv_api {
    ($(pub fn $name:ident($($param:ident: $ty:ty),* $(,)?) $(-> $result:ty)?;)*) => {
        struct Api {
            library: libloading::Library,
            time_ns: Option<unsafe extern "C" fn(*mut mpv_handle) -> i64>,
            $($name: unsafe extern "C" fn($($ty),*) $(-> $result)?,)*
        }

        impl Api {
            unsafe fn load(library: libloading::Library) -> io::Result<Self> {
                Ok(Self {
                    time_ns: unsafe { library.get(c"mpv_get_time_ns".to_bytes_with_nul()).ok().map(|f| *f) },
                    $($name: unsafe {
                        *library.get(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|error| io::Error::other(format!("{}: {error}", stringify!($name))))?
                    },)*
                    library,
                })
            }
        }

        $(
            #[inline]
            pub unsafe fn $name($($param: $ty),*) $(-> $result)? {
                let api = API.get().expect("libmpv must be loaded before using its API");
                unsafe { (api.$name)($($param),*) }
            }
        )*
    }
}

include!("bindings.rs");

static API: std::sync::OnceLock<Api> = std::sync::OnceLock::new();

pub fn library() -> Option<&'static libloading::Library> {
    API.get().map(|api| &api.library)
}

pub unsafe fn mpv_get_time_ns(ctx: *mut mpv_handle) -> i64 {
    let api = API.get().expect("libmpv must be loaded before using its API");
    match api.time_ns {
        Some(time_ns) => unsafe { time_ns(ctx) },
        None => unsafe { (api.mpv_get_time_us)(ctx) }.saturating_mul(1_000),
    }
}

unsafe fn open(path: &std::path::Path) -> io::Result<Api> {
    #[cfg(windows)]
    let library = {
        use libloading::os::windows::{
            Library, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
        unsafe { Library::load_with_flags(path, flags) }
            .map_err(io::Error::other)?
            .into()
    };
    #[cfg(unix)]
    let library = {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        unsafe { Library::open(Some(path), RTLD_LOCAL | RTLD_NOW) }
            .map_err(io::Error::other)?
            .into()
    };
    let api = unsafe { Api::load(library)? };
    let version = unsafe { (api.mpv_client_api_version)() };
    if version >> 16 != 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("libmpv client API {}.{}, expected 2.x", version >> 16, version & 0xffff),
        ));
    }
    Ok(api)
}

pub unsafe fn verify(path: &std::path::Path) -> io::Result<()> {
    unsafe { open(path) }.map(drop)
}

pub unsafe fn load(path: &std::path::Path) -> io::Result<()> {
    unsafe { load_checked(path, |_| Ok(())) }
}

pub unsafe fn load_checked(
    path: &std::path::Path,
    validate: impl FnOnce(&libloading::Library) -> io::Result<()>,
) -> io::Result<()> {
    static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOADING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if API.get().is_none() {
        let api = unsafe { open(path)? };
        validate(&api.library)?;
        let _ = API.set(api);
    }
    Ok(())
}

pub fn mpv_error_str(e: mpv_error) -> &'static str {
    let raw = unsafe { mpv_error_string(e) };
    unsafe { ::std::ffi::CStr::from_ptr(raw) }.to_str().unwrap()
}
