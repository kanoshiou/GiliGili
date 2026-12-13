mod archive;
mod font;
pub(crate) use font::FILENAME as CUSTOM_FONT_FILENAME;
mod webdav;

use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

use app_core::backup::{
    ApplyReport, BackupInput, BackupSettings, CustomFont, FontFile, Format, LocalData, PreparedImport,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use tempfile::NamedTempFile;

use crate::{
    accounts::{AccountBackup, AccountStore},
    error_log,
    history::{HistoryPreferences, HistoryStore},
    paths::data_dir,
    reset, settings,
};

pub use webdav::WebDav;

const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const APPLICATION: &str = "giligili";
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Settings,
    Accounts,
    Archive,
}

pub struct LocalFiles;

impl<S: BackupSettings + Send + 'static> LocalData<S> for LocalFiles {
    fn load_settings(&self) -> io::Result<S> {
        settings::load()
    }

    fn save_settings(&self, settings: &S) -> io::Result<()> {
        settings::save(settings)
    }

    fn encode_backup(&self, format: Format, settings: &S) -> Result<Vec<u8>, String> {
        encode(format, settings, &data_dir()?)
    }

    fn write_backup(&self, format: Format, path: &Path, settings: &S) -> Result<(), String> {
        let bytes = self.encode_backup(format, settings)?;
        write_private(path, &bytes).map_err(|_| "无法保存备份文件。".to_owned())
    }

    fn prepare_backup(
        &self,
        format: Format,
        input: BackupInput<'_>,
    ) -> Result<Box<dyn PreparedImport<S>>, String> {
        let import = match input {
            BackupInput::File(path) => {
                let file = File::open(path).map_err(|_| "无法打开备份文件。")?;
                decode(format, &read_bounded(file, max_bytes(format))?)?
            }
            BackupInput::Bytes(bytes) => decode(format, bytes)?,
        };
        Ok(Box::new(import))
    }

    fn prepare_settings_reset(&self) -> Box<dyn PreparedImport<S>> {
        Box::new(Import(ImportData::ResetSettings))
    }

    fn load_font(&self) -> Result<Option<CustomFont>, String> {
        font::load_record(&data_dir()?)?.map(font::decode_record).transpose()
    }

    fn install_font(&self, path: &Path) -> Result<FontFile, String> {
        font::install_font(&data_dir()?, path)
    }

    fn remove_font(&self) -> Result<(), String> {
        font::reset_font(&data_dir()?)
    }

    fn schedule_reset(&self) -> io::Result<()> {
        reset::schedule()
    }

    fn run_pending_reset(&self) -> Result<bool, String> {
        reset::run_pending()
    }

    fn record_error(&self, event: &str, detail: &str) {
        error_log::record(event, detail);
    }

    fn error_log_directory(&self) -> io::Result<std::path::PathBuf> {
        data_dir().map_err(io::Error::other)
    }

    fn error_log_size(&self) -> io::Result<u64> {
        error_log::size()
    }

    fn read_error_log(&self) -> io::Result<String> {
        error_log::error_log()
    }

    fn clear_error_log(&self) -> io::Result<()> {
        error_log::clear_log()
    }

    fn uninstall_data_size(&self, data: app_core::backup::UninstallData) -> io::Result<u64> {
        crate::uninstall::size(data)
    }
}

fn max_bytes(format: Format) -> usize {
    match format {
        Format::Settings | Format::Accounts => MAX_JSON_BYTES,
        Format::Archive => archive::MAX_BYTES,
    }
}

fn decode<S: BackupSettings>(format: Format, bytes: &[u8]) -> Result<Import<S>, String> {
    check_size(bytes.len(), max_bytes(format))?;
    let import = match format {
        Format::Settings => ImportData::Settings(Box::new(SettingsSnapshot::decode(bytes)?)),
        Format::Accounts => ImportData::Accounts(decode_json(bytes, Kind::Accounts)?),
        Format::Archive => ImportData::Archive(Box::new(archive::Archive::decode(bytes)?)),
    };
    Ok(Import(import))
}

fn encode(format: Format, settings: &impl BackupSettings, directory: &Path) -> Result<Vec<u8>, String> {
    let bytes = match format {
        Format::Settings => SettingsSnapshot::capture(settings, &history_store(directory)?)?.encode()?,
        Format::Accounts => encode_accounts(&account_store(directory)?)?,
        Format::Archive => archive::encode(settings, directory)?,
    };
    check_size(bytes.len(), max_bytes(format))?;
    Ok(bytes)
}

#[derive(Deserialize, Serialize)]
struct Header {
    app: String,
    version: u32,
    kind: Kind,
}

impl Header {
    fn new(kind: Kind) -> Self {
        Self {
            app: APPLICATION.to_owned(),
            version: SCHEMA_VERSION,
            kind,
        }
    }

    fn check(&self, kind: Kind) -> Result<(), String> {
        if self.app != APPLICATION {
            return Err("此备份来自其他应用。".to_owned());
        }
        if self.version != SCHEMA_VERSION {
            return Err(format!("此版本不支持格式版本 {} 的备份。", self.version));
        }
        if self.kind != kind {
            return Err("备份类别与所选导入方式不符。".to_owned());
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Envelope<T> {
    #[serde(flatten)]
    header: Header,
    data: T,
}

fn encode_json<T: Serialize>(value: &T, kind: Kind) -> Result<Vec<u8>, String> {
    let envelope = Envelope { header: Header::new(kind), data: value };
    serde_json::to_vec_pretty(&envelope).map_err(|_| "无法生成备份内容。".to_owned())
}

fn decode_json<T: DeserializeOwned>(bytes: &[u8], kind: Kind) -> Result<T, String> {
    #[derive(Deserialize)]
    struct Encoded<'a> {
        #[serde(flatten)]
        header: Header,
        #[serde(borrow)]
        data: &'a RawValue,
    }

    let envelope: Encoded<'_> = serde_json::from_slice(bytes).map_err(|_| "备份格式有误。")?;
    envelope.header.check(kind)?;
    serde_json::from_str(envelope.data.get()).map_err(|_| "备份数据格式有误。".to_owned())
}

#[derive(Deserialize, Serialize)]
#[serde(bound(serialize = "S: Serialize", deserialize = "S: DeserializeOwned"))]
struct SettingsSnapshot<S> {
    #[serde(serialize_with = "serialize_settings")]
    settings: S,
    preferences: HistoryPreferences,
}

fn serialize_settings<S: serde::Serializer>(
    settings: &impl Serialize,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(settings).map_err(serde::ser::Error::custom)?;
    value
        .as_object_mut()
        .ok_or_else(|| serde::ser::Error::custom("设置必须为 JSON 对象。"))?
        .remove("webdav");
    value.serialize(serializer)
}

impl<S: Serialize> SettingsSnapshot<S> {
    fn capture(settings: S, history: &HistoryStore) -> Result<Self, String> {
        let preferences = history.backup_preferences().map_err(|_| "无法读取播放和搜索偏好。")?;
        Ok(Self { settings, preferences })
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        encode_json(self, Kind::Settings)
    }
}

impl<S: BackupSettings> SettingsSnapshot<S> {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut snapshot: Self = decode_json(bytes, Kind::Settings)?;
        snapshot.settings.normalize_backup();
        snapshot.preferences.normalize()?;
        Ok(snapshot)
    }

    fn apply(
        self,
        current_settings: &S,
        history: &Result<HistoryStore, String>,
        report: &mut ApplyReport<S>,
    ) {
        let mut settings = self.settings;
        settings.retain_webdav(current_settings);
        let saved = settings::save(&settings).map_err(|_| "无法保存设置。".to_owned());
        if report.record("应用设置", saved) {
            report.settings = Some(settings);
        }
        report.record(
            "播放和搜索偏好",
            update_history(history, |store| store.restore_preferences(&self.preferences)),
        );
    }
}

struct Import<S>(ImportData<S>);

enum ImportData<S> {
    Settings(Box<SettingsSnapshot<S>>),
    Accounts(AccountBackup),
    Archive(Box<archive::Archive<S>>),
    ResetSettings,
}

impl<S: BackupSettings + Send> PreparedImport<S> for Import<S> {
    fn confirmation(&self) -> String {
        match &self.0 {
            ImportData::Settings(_) => "将覆盖应用设置、播放和搜索偏好。".to_owned(),
            ImportData::Accounts(_) => "将覆盖本地登录信息和各用途的账号选择。".to_owned(),
            ImportData::Archive(backup) => backup.confirmation(),
            ImportData::ResetSettings => {
                "将重置应用设置、播放和搜索偏好，保留登录信息与离线缓存。".to_owned()
            }
        }
    }

    fn apply(self: Box<Self>, current_settings: &S) -> Result<ApplyReport<S>, String> {
        Ok((*self).apply_at(current_settings, &data_dir()?))
    }
}

impl<S: BackupSettings> Import<S> {
    fn apply_at(self, current_settings: &S, directory: &Path) -> ApplyReport<S> {
        let mut report = ApplyReport::default();
        match self.0 {
            ImportData::Settings(snapshot) => {
                snapshot.apply(current_settings, &history_store(directory), &mut report);
            }
            ImportData::Accounts(accounts) => apply_accounts(Ok(accounts), directory, &mut report),
            ImportData::Archive(backup) => backup.apply(current_settings, directory, &mut report),
            ImportData::ResetSettings => {
                let snapshot = SettingsSnapshot {
                    settings: current_settings.reset_preferences(),
                    preferences: HistoryPreferences::default(),
                };
                snapshot.apply(current_settings, &history_store(directory), &mut report);
            }
        }
        report
    }
}

fn apply_accounts<S>(
    accounts: Result<AccountBackup, String>,
    directory: &Path,
    report: &mut ApplyReport<S>,
) {
    let result = accounts.and_then(|accounts| {
        account_store(directory)?
            .restore_backup(&accounts)
            .map_err(|error| error.to_string())
    });
    report.accounts_changed = report.record("登录信息", result);
}

fn account_store(data_dir: &Path) -> Result<AccountStore, String> {
    AccountStore::open(data_dir.join(AccountStore::FILENAME)).map_err(|error| error.to_string())
}

fn encode_accounts(store: &AccountStore) -> Result<Vec<u8>, String> {
    let snapshot = store.backup().map_err(|error| error.to_string())?;
    encode_json(&snapshot, Kind::Accounts)
}

fn history_store(data_dir: &Path) -> Result<HistoryStore, String> {
    HistoryStore::open(data_dir.join(HistoryStore::FILENAME))
        .map_err(|_| "无法访问本地历史数据库。".to_owned())
}

fn update_history<E>(
    history: &Result<HistoryStore, String>,
    apply: impl FnOnce(&HistoryStore) -> Result<(), E>,
) -> Result<(), String> {
    apply(history.as_ref().map_err(Clone::clone)?).map_err(|_| "无法写入本地历史数据库。".to_owned())
}

fn read_bounded(input: impl Read, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    input
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取备份内容。")?;
    check_size(bytes.len(), limit)?;
    Ok(bytes)
}

fn check_size(size: usize, limit: usize) -> Result<(), String> {
    if size <= limit {
        Ok(())
    } else {
        Err("备份内容超过大小限制。".to_owned())
    }
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
