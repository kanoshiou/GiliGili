use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use url::Url;

use crate::Application;

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct WebDavPrefs {
    pub address: String,
    pub username: String,
    pub password: String,
    pub directory: String,
}

impl WebDavPrefs {
    pub const INVALID_ADDRESS: &str = "请输入有效的 HTTP 或 HTTPS WebDAV 地址。";

    pub fn validate_for_save(&self) -> Result<(), String> {
        if self == &Self::default() {
            return Ok(());
        }
        self.directory_url().map(|_| ())
    }

    pub fn directory_url(&self) -> Result<Url, String> {
        let mut destination = Url::parse(self.address.trim()).map_err(|_| Self::INVALID_ADDRESS)?;
        if !matches!(destination.scheme(), "http" | "https") || destination.host().is_none() {
            return Err(Self::INVALID_ADDRESS.to_owned());
        }
        if destination.query().is_some() || destination.fragment().is_some() {
            return Err("WebDAV 地址不能包含查询参数或片段。".to_owned());
        }
        destination.set_password(None).map_err(|_| Self::INVALID_ADDRESS)?;
        destination.set_username("").map_err(|_| Self::INVALID_ADDRESS)?;
        let mut path = destination.path_segments_mut().map_err(|_| Self::INVALID_ADDRESS)?;
        path.pop_if_empty();
        for segment in self.directory.trim().split('/').filter(|part| !part.is_empty()) {
            if matches!(segment, "." | "..") || segment.contains(['\\', '\0']) {
                return Err("WebDAV 目录路径有误。".to_owned());
            }
            path.push(segment);
        }
        path.push("");
        drop(path);
        Ok(destination)
    }
}

pub trait BackupTransfer: Send + Sync {
    fn check(&self, prefs: &WebDavPrefs) -> Result<(), String>;
    fn upload(&self, prefs: &WebDavPrefs, bytes: &[u8]) -> Result<(), String>;
    fn download(&self, prefs: &WebDavPrefs) -> Result<Vec<u8>, String>;
}

pub trait BackupSettings: Default + Serialize + DeserializeOwned {
    fn normalize_backup(&mut self);
    fn retain_webdav(&mut self, current: &Self);
    fn reset_preferences(&self) -> Self;
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Format {
    Settings,
    Accounts,
    Archive,
}

impl Format {
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Settings => "giligili-settings.json",
            Self::Accounts => "giligili-accounts.json",
            Self::Archive => "giligili-data.zip",
        }
    }
}

pub enum BackupInput<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

pub struct CustomFont {
    pub file: FontFile,
    pub bytes: Vec<u8>,
    pub family: String,
}

#[derive(Clone)]
pub struct FontFile {
    pub name: String,
    pub content_id: u64,
}

impl FontFile {
    pub fn new(name: String, bytes: &[u8]) -> Self {
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        Self { name, content_id: hasher.finish() }
    }
}

pub enum FontChange {
    Installed(FontFile),
    Removed,
}

pub trait LocalData<S>: Send + Sync {
    fn load_settings(&self) -> io::Result<S>;

    fn save_settings(&self, settings: &S) -> io::Result<()>;

    fn encode_backup(&self, format: Format, settings: &S) -> Result<Vec<u8>, String>;

    fn write_backup(&self, format: Format, path: &Path, settings: &S) -> Result<(), String>;

    fn prepare_backup(
        &self,
        format: Format,
        input: BackupInput<'_>,
    ) -> Result<Box<dyn PreparedImport<S>>, String>;

    fn prepare_settings_reset(&self) -> Box<dyn PreparedImport<S>>;

    fn load_font(&self) -> Result<Option<CustomFont>, String>;

    fn install_font(&self, path: &Path) -> Result<FontFile, String>;

    fn remove_font(&self) -> Result<(), String>;

    fn schedule_reset(&self) -> io::Result<()>;

    fn run_pending_reset(&self) -> Result<bool, String>;

    fn record_error(&self, event: &str, detail: &str);

    fn error_log_directory(&self) -> io::Result<std::path::PathBuf>;

    fn error_log_size(&self) -> io::Result<u64>;

    fn read_error_log(&self) -> io::Result<String>;

    fn clear_error_log(&self) -> io::Result<()>;

    fn uninstall_data_size(&self, data: UninstallData) -> io::Result<u64>;
}

#[derive(Clone, Copy)]
pub enum UninstallData {
    CacheAndLogs,
    Configuration,
}

#[derive(Clone, Copy)]
pub struct UninstallScope {
    pub cache_and_logs: bool,
    pub configuration: bool,
}

impl Default for UninstallScope {
    fn default() -> Self {
        Self { cache_and_logs: true, configuration: false }
    }
}

impl UninstallScope {
    pub fn selected(self) -> impl Iterator<Item = UninstallData> {
        [
            self.cache_and_logs.then_some(UninstallData::CacheAndLogs),
            self.configuration.then_some(UninstallData::Configuration),
        ]
        .into_iter()
        .flatten()
    }
}

pub trait PreparedImport<S>: Send {
    fn confirmation(&self) -> String;

    fn apply(self: Box<Self>, current_settings: &S) -> Result<ApplyReport<S>, String>;
}

#[derive(Default)]
pub struct ApplyReport<S> {
    pub settings: Option<S>,
    pub accounts_changed: bool,
    pub font_change: Option<FontChange>,
    succeeded: Vec<&'static str>,
    failed: Vec<(&'static str, String)>,
}

impl<S> ApplyReport<S> {
    pub fn record(&mut self, label: &'static str, result: Result<(), String>) -> bool {
        match result {
            Ok(()) => {
                self.succeeded.push(label);
                true
            }
            Err(error) => {
                self.failed.push((label, error));
                false
            }
        }
    }

    pub fn has_failures(&self) -> bool {
        !self.failed.is_empty()
    }

    pub fn message(&self) -> String {
        let mut lines = Vec::new();
        if !self.succeeded.is_empty() {
            lines.push(format!("已恢复：{}。", self.succeeded.join("、")));
        }
        for (label, error) in &self.failed {
            lines.push(format!("{label}恢复失败。{error}"));
        }
        lines.join("\n")
    }
}

impl Application {
    pub fn check_webdav(&self, prefs: &WebDavPrefs) -> Result<(), String> {
        self.backup.check(prefs)
    }

    pub fn upload_settings_backup<S>(
        &self,
        local: &dyn LocalData<S>,
        prefs: &WebDavPrefs,
        settings: &S,
    ) -> Result<(), String> {
        let bytes = local.encode_backup(Format::Settings, settings)?;
        self.backup.upload(prefs, &bytes)
    }

    pub fn prepare_webdav_restore<S>(
        &self,
        local: &dyn LocalData<S>,
        prefs: &WebDavPrefs,
    ) -> Result<Box<dyn PreparedImport<S>>, String> {
        let bytes = self.backup.download(prefs)?;
        local.prepare_backup(Format::Settings, BackupInput::Bytes(&bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webdav_save_accepts_clearing_or_a_valid_directory_without_connecting() {
        let mut prefs = WebDavPrefs::default();
        assert!(prefs.validate_for_save().is_ok());
        prefs.username = "user".into();
        assert!(prefs.validate_for_save().is_err());
        for address in ["invalid", "file:///local", "https://example.org/?key=value"] {
            prefs.address = address.into();
            assert!(prefs.validate_for_save().is_err());
        }
        prefs.address = "https://example.org/dav".into();
        prefs.directory = "../backup".into();
        assert!(prefs.validate_for_save().is_err());
        prefs.directory = "/my backups/".into();
        assert!(prefs.validate_for_save().is_ok());
        assert_eq!(
            prefs.directory_url().unwrap().as_str(),
            "https://example.org/dav/my%20backups/"
        );
    }
}
