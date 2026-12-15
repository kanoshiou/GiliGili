use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::process::{execute, read};

pub const PATCH: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/macos/libmpv-videotoolbox.patch");
pub const LIBRARY: &str = "libmpv.2.dylib";
const REVISION: &str = "b0841e8c4d156b8403dc1876c4cbd9011eb583f3";

pub fn verify_mpv(path: &Path) -> Result<()> {
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    let symbols = read(Command::new("nm").args(["-arch", arch, "-gU"]).arg(path))?;
    ensure!(
        symbols
            .lines()
            .any(|line| line.split_whitespace().next_back()
                == Some("_mpv_giligili_render_videotoolbox_v1")),
        "Missing VideoToolbox patch in {}",
        path.display()
    );
    ensure!(
        symbols
            .lines()
            .any(|line| line.split_whitespace().next_back() == Some("_mpv_giligili_interpolate_v1")),
        "Missing interpolation patch in {}",
        path.display()
    );
    Ok(())
}

pub fn build_mpv(directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let directory = directory.canonicalize()?;
    let source = directory.join("source");
    let build = directory.join("build");
    ensure!(
        !source.try_exists()? && !build.try_exists()?,
        "Use a fresh libmpv build directory"
    );
    let origin = env::var_os("GILIGILI_MPV_SOURCE")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://github.com/mpv-player/mpv.git".into());
    execute(Command::new("git").args(["init", "-q"]).arg(&source))?;
    let git = || {
        let mut command = Command::new("git");
        command.arg("-C").arg(&source);
        command
    };
    execute(git().args(["fetch", "-q", "--depth", "1"]).arg(origin).arg(REVISION))
        .context("无法获取固定版本的 mpv 源码")?;
    execute(git().args(["checkout", "-q", "--detach", REVISION]))?;
    execute(git().arg("apply").arg(PATCH))?;
    let epoch = read(git().args(["show", "-s", "--format=%ct", REVISION]))?;
    let meson = || {
        let mut command = Command::new("uvx");
        command.env("SOURCE_DATE_EPOCH", epoch.trim()).args([
            "--from",
            "meson==1.11.0",
            "--with",
            "ninja==1.13.0",
            "meson",
        ]);
        command
    };
    execute(meson().arg("setup").arg(&build).arg(source).args([
        "--buildtype=release",
        "-Dlibmpv=true",
        "-Dcplayer=false",
        "-Dgpl=false",
        "-Dbuild-date=false",
        "-Dcocoa=enabled",
        "-Dgl=enabled",
        "-Dgl-cocoa=enabled",
        "-Dvideotoolbox-gl=enabled",
        "-Dmanpage-build=disabled",
        "-Dhtml-build=disabled",
        "-Dpdf-build=disabled",
    ]))?;
    execute(meson().args(["compile", "-C"]).arg(&build))?;
    let library = build.join(LIBRARY);
    verify_mpv(&library)?;
    Ok(library)
}

pub fn configured_library() -> Result<Option<PathBuf>> {
    if let Some(path) = env::var_os("GILIGILI_PATCHED_LIBMPV").filter(|s| !s.is_empty()) {
        let path = PathBuf::from(path).canonicalize()?;
        verify_mpv(&path)?;
        return Ok(Some(path));
    }
    Ok(None)
}

pub fn cache_path() -> Result<PathBuf> {
    let root = env::home_dir()
        .context("无法定位用户缓存目录")?
        .join("Library/Caches/GiliGili/libmpv");
    let mut digest = Sha256::new();
    digest.update(include_bytes!("mpv.rs"));
    digest.update(fs::read(PATCH)?);
    let key = format!("{}-{:x}", env::consts::ARCH, digest.finalize());
    Ok(root.join(key).join(LIBRARY))
}

pub fn ensure_cached(library: &Path) -> Result<()> {
    let directory = library.parent().context("无效的 libmpv 缓存路径")?;
    fs::create_dir_all(directory)?;
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("build.lock"))?;
    lock.lock()?;
    if library.is_file() && verify_mpv(library).is_ok() {
        return Ok(());
    }
    let staging = tempfile::tempdir_in(directory)?;
    let built = build_mpv(staging.path())?;
    fs::rename(built, library)?;
    Ok(())
}
