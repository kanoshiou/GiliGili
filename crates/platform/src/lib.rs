#[cfg(any(target_os = "macos", target_os = "windows"))]
pub mod audio_output;
pub mod desktop;
pub mod media_session;
#[cfg(target_os = "macos")]
pub mod memory_pressure;
#[cfg(target_os = "linux")]
pub mod notification;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod uninstall;
pub mod updates;

#[cfg(windows)]
pub mod package;

pub const REPOSITORY_URL: &str = "https://github.com/mengdehong/GiliGili";
pub const APP_NAME: &str = "GiliGili";

pub fn diagnostic_environment() -> &'static str {
    static INFO: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INFO.get_or_init(|| {
        let version = sysinfo::System::os_version().unwrap_or_else(|| "未知版本".into());
        let renderer = if cfg!(target_os = "macos") {
            "Metal"
        } else if cfg!(windows) {
            "Direct3D 11"
        } else {
            "wgpu"
        };
        format!(
            "{APP_NAME} v{}\n系统：{} {version}\n应用架构：{}\n界面渲染：GPUI / {renderer}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
    })
}

const APP_ID: &str = "giligili";
