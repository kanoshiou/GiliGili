use super::{Bundle, execute, read, root, scripts};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn download(dir: &Path, name: &str, url: &str, checksum: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    execute(
        Command::new("curl")
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--retry",
                "3",
                "--output",
            ])
            .arg(&path)
            .arg(url),
    )?;
    let digest = Sha256::digest(fs::read(&path)?);
    ensure!(format!("{digest:x}") == checksum, "Invalid checksum for {name}");
    Ok(path)
}

fn build_xkbcommon(dir: &Path, app: &Path) -> Result<PathBuf> {
    let archive = download(
        dir,
        "libxkbcommon.tar.gz",
        "https://codeload.github.com/xkbcommon/libxkbcommon/tar.gz/refs/tags/xkbcommon-1.13.3",
        "b50339154ec5351fe985cfa874cd3367e1e656b2688a1f23f3ed856fbb94d6f2",
    )?;
    let source = dir.join("libxkbcommon");
    let build = dir.join("xkb-build");
    fs::create_dir(&source)?;
    execute(
        Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .args(["--strip-components=1", "-C"])
            .arg(&source),
    )?;
    execute(Command::new("meson").arg("setup").arg(&build).arg(&source).args([
        "--prefix=/usr",
        "--buildtype=minsize",
        "-Ddebug=false",
        "-Denable-tools=false",
        "-Denable-xkbregistry=false",
    ]))?;
    execute(
        Command::new("meson")
            .args(["compile", "-C"])
            .arg(&build)
            .args(["xkbcommon", "xkbcommon-x11"]),
    )?;
    let licenses = app.join("usr/share/licenses/libxkbcommon");
    fs::create_dir_all(&licenses)?;
    fs::copy(source.join("LICENSE"), licenses.join("LICENSE"))?;
    Ok(build)
}

fn playback_libraries(mpv: &Path) -> Result<Vec<PathBuf>> {
    let dependencies = read(Command::new("ldd").env("LC_ALL", "C").arg(mpv))?;
    let mut libraries = vec![mpv.to_owned()];
    for line in dependencies.lines() {
        let Some((name, path)) = line.trim().split_once(" => ") else {
            continue;
        };
        ensure!(path != "not found", "Missing libmpv dependency {name}");
        if matches!(
            name,
            "libasound.so.2"
                | "libpipewire-0.3.so.0"
                | "libjack.so.0"
                | "libusb-1.0.so.0"
                | "libfribidi.so.0"
                | "libharfbuzz.so.0"
                | "libgpg-error.so.0"
                | "libcom_err.so.2"
        ) {
            let (path, _) = path.rsplit_once(" (").context("Invalid ldd output")?;
            libraries.push(PathBuf::from(path));
        }
    }
    Ok(libraries)
}

pub(super) fn bundle(bundle: Bundle<'_>) -> Result<()> {
    let library = match std::env::var_os("MPV_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("libmpv.so.2"),
        None => crate::mpv::cached_library()?,
    };
    ensure!(library.is_file(), "Missing {}", library.display());
    let libraries = playback_libraries(&library)?;
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let app = dir.join("GiliGili.AppDir");
    let linuxdeploy = download(
        dir,
        "linuxdeploy",
        "https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage",
        "c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d",
    )?;
    let appimagetool = download(
        dir,
        "appimagetool",
        "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
        "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
    )?;
    let runtime = download(
        dir,
        "runtime",
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
        "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
    )?;
    let patchelf_archive = download(
        dir,
        "patchelf_archive",
        "https://github.com/NixOS/patchelf/releases/download/0.19.3/patchelf-0.19.3-x86_64.tar.gz",
        "38861b171079e440b25ac86483284f690d0ee7921dba98b0c8fe04a9b0a11667",
    )?;
    execute(
        Command::new("tar")
            .arg("-xf")
            .arg(patchelf_archive)
            .arg("-C")
            .arg(dir)
            .arg("./bin/patchelf"),
    )?;
    execute(Command::new("chmod").arg("+x").arg(&linuxdeploy).arg(&appimagetool))?;
    let licenses = app.join("usr/share/licenses/iconoir");
    fs::create_dir_all(&licenses)?;
    fs::copy(root().join("crates/ui-kit/assets/iconoir/LICENSE"), licenses.join("LICENSE"))?;
    let desktop = dir.join("giligili.desktop");
    let template = fs::read_to_string(scripts("linux").join("giligili.desktop"))?;
    fs::write(
        &desktop,
        format!("{}\nX-AppImage-Version={}\n", template.trim_end(), bundle.version),
    )?;
    let tool = |path: PathBuf| {
        let mut cmd = Command::new(path);
        cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1")
            .env("NO_STRIP", "1")
            .env("PATCHELF", dir.join("bin/patchelf"));
        cmd
    };
    let xkb = build_xkbcommon(dir, &app)?;
    let mut deploy = tool(linuxdeploy);
    deploy.env("LD_LIBRARY_PATH", xkb);
    for path in &libraries {
        deploy.arg("--library").arg(path);
    }
    execute(
        deploy
            .arg("--appdir")
            .arg(&app)
            .arg("--executable")
            .arg(bundle.binary)
            .arg("--desktop-file")
            .arg(desktop)
            .arg("--icon-file")
            .arg(root().join("logo.svg"))
            .args(["--icon-filename", "giligili", "--custom-apprun"])
            .arg(scripts("linux").join("AppRun")),
    )?;
    let lib = app.join("usr/lib");
    for path in &libraries {
        let bundled = lib.join(path.file_name().context("Missing library name")?);
        ensure!(bundled.is_file(), "Missing {}", bundled.display());
    }
    unsafe { libmpv2_sys::verify(&lib.join("libmpv.so.2")) }.context("Cannot load bundled libmpv")?;
    execute(
        tool(appimagetool)
            .env("ARCH", "x86_64")
            .arg("--runtime-file")
            .arg(runtime)
            .args(
                ["-processors", "2", "-b", "256K", "-Xcompression-level", "19"]
                    .into_iter()
                    .flat_map(|arg| ["--mksquashfs-opt", arg]),
            )
            .arg(app)
            .arg(bundle.output),
    )?;
    execute(Command::new("test").arg("-x").arg(bundle.output))
}
