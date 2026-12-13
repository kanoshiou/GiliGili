use std::{io, path::PathBuf};

pub(super) fn load_library() -> io::Result<()> {
    if libmpv2_sys::library().is_some() {
        return Ok(());
    }
    let path = library_path()?;
    unsafe { libmpv2_sys::load(&path) }.map_err(|error| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let hint = if path.is_absolute() {
            "请重新安装完整的应用包。"
        } else {
            "请安装或更新系统的 mpv 软件包。"
        };
        io::Error::new(error.kind(), format!("{name} 或其依赖不可用。{hint}（{error}）"))
    })
}

#[cfg(windows)]
fn library_path() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("libmpv-2.dll"))
}

#[cfg(target_os = "linux")]
fn library_path() -> io::Result<PathBuf> {
    if let Some(app) = std::env::var_os("APPDIR").map(PathBuf::from)
        && app.is_absolute()
        && std::env::current_exe()?.parent() == Some(app.join("usr/bin").as_path())
    {
        return Ok(app.join("usr/lib/libmpv.so.2"));
    }
    Ok(PathBuf::from("libmpv.so.2"))
}

#[cfg(target_os = "macos")]
fn library_path() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let directory = exe.parent().ok_or_else(|| io::Error::other("无法定位应用目录"))?;
    let directory = if directory.ends_with("Contents/MacOS") {
        directory.join("../Frameworks")
    } else if cfg!(target_arch = "aarch64") {
        PathBuf::from("/opt/homebrew/opt/mpv/lib")
    } else {
        PathBuf::from("/usr/local/opt/mpv/lib")
    };
    Ok(directory.join("libmpv.2.dylib"))
}
