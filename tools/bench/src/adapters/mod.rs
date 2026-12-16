use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum TargetName {
    Giligili,
    Bilibili,
    Chrome,
    Safari,
    Piliplus,
    Custom,
}

impl fmt::Display for TargetName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Giligili => "giligili",
            Self::Bilibili => "bilibili",
            Self::Chrome => "chrome",
            Self::Safari => "safari",
            Self::Piliplus => "piliplus",
            Self::Custom => "custom",
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AppTarget {
    pub name: TargetName,
    pub path: PathBuf,
    pub executable: PathBuf,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub build: Option<String>,
    pub architectures: Vec<String>,
    pub kind: TargetKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Bundle,
    Executable,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum DanmakuState {
    #[serde(rename = "false")]
    Off,
    #[serde(rename = "mixed")]
    Reduced,
    #[serde(rename = "true")]
    On,
}

#[cfg(target_os = "macos")]
pub mod presets;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChromeLoginSource {
    #[default]
    Guest,
    CookieFile,
    TestProfile,
    RealProfile,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ChromeStartupMode {
    #[default]
    Isolated,
    RealProfileCold,
    ResidentTabOpen,
}

#[cfg(target_os = "macos")]
pub mod chrome;

#[cfg(target_os = "macos")]
pub mod bilibili;
