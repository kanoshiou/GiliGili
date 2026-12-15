use std::{
    io::{self, Read},
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use http::HeaderValue;
use media_core::source::{LocalMedia, TrackVolume};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    Application,
    accounts::{AccountReader, AccountScope, AccountSelection, Identity, Purpose, account_cookie},
    download::{Episode, Group, Marker, OfflineDownloads, Subtitle},
    links::Bvid,
    streams::VideoQuality,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct Key {
    pub bvid: Bvid,
    pub cid: NonZeroU64,
    pub kind: Kind,
}

impl Key {
    pub fn storage_id(&self) -> String {
        match self.kind {
            Kind::Video => self.cid.to_string(),
            Kind::Audio => format!("{}.audio", self.cid),
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Kind {
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Options {
    Video { video: u32, audio: Option<u32>, play_info: bool },
    Audio { audio_quality: u32 },
}

impl Options {
    pub fn kind(self) -> Kind {
        match self {
            Self::Video { .. } => Kind::Video,
            Self::Audio { .. } => Kind::Audio,
        }
    }

    pub fn request_quality(self) -> u32 {
        match self {
            Self::Video { video, .. } => video,
            Self::Audio { .. } => VideoQuality::P8k.code(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Queued,
    Downloading,
    Paused,
    Failed(String),
    Complete,
    Removing,
    DeleteFailed(String),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub episode: Episode,
    pub options: Options,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<Identity>,
    pub state: State,
    pub position_ms: u64,
    root: PathBuf,
    #[serde(skip)]
    pub progress: Progress,
}

impl Entry {
    pub fn key(&self) -> Key {
        Key {
            bvid: self.episode.bvid.clone(),
            cid: self.episode.cid,
            kind: self.options.kind(),
        }
    }

    pub fn has_key(&self, key: &Key) -> bool {
        self.episode.cid == key.cid && self.episode.bvid == key.bvid && self.options.kind() == key.kind
    }

    pub fn new(episode: Episode, options: Options, account: Identity, root: PathBuf) -> Self {
        Self {
            episode,
            options,
            account: Some(account),
            state: State::Queued,
            position_ms: 0,
            root,
            progress: Progress::default(),
        }
    }

    pub fn directory(&self) -> PathBuf {
        self.root
            .join("giligili-cache")
            .join(self.episode.bvid.as_str())
            .join(self.key().storage_id())
    }

    pub fn recover(&mut self, cached_duration: impl FnOnce() -> Result<Option<u64>, String>) -> bool {
        if matches!(self.state, State::Complete | State::Removing | State::DeleteFailed(_)) {
            return false;
        }
        let (state, duration) = match cached_duration() {
            Ok(Some(duration)) => (State::Complete, Some(duration)),
            Ok(None) if self.state == State::Downloading => (State::Queued, None),
            Ok(None) => return false,
            Err(error) => (State::Failed(error), None),
        };
        if state == self.state {
            return false;
        }
        self.state = state;
        if let Some(duration) = duration {
            self.episode.duration_ms = duration;
        }
        true
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metadata {
    pub subtitles: Vec<Subtitle>,
    pub chapters: Vec<Marker>,
    pub clips: Vec<Marker>,
    pub volume: Option<TrackVolume>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    Danmaku,
    Sponsor,
    Group,
    Volume,
    PlayInfo,
}

impl UpdateKind {
    pub const ALL: [Self; 5] = [Self::Danmaku, Self::Sponsor, Self::Group, Self::Volume, Self::PlayInfo];

    pub fn label(self) -> &'static str {
        match self {
            Self::Danmaku => "弹幕",
            Self::Sponsor => "空降片段",
            Self::Group => "合集信息",
            Self::Volume => "音量均衡",
            Self::PlayInfo => "字幕和分段信息",
        }
    }
}

#[derive(Clone, Copy)]
pub enum MediaContent {
    Full(Option<u64>),
    Partial { start: u64, end: u64, total: u64 },
}

impl MediaContent {
    pub fn size(self) -> Option<u64> {
        match self {
            Self::Full(size) => size,
            Self::Partial { total, .. } => Some(total),
        }
    }
}

pub struct MediaResponse {
    pub content: MediaContent,
    pub etag: Option<String>,
    pub body: Box<dyn Read>,
}

pub trait MediaTransport {
    fn request(
        &self,
        url: &str,
        referer: &str,
        start: u64,
        end: Option<u64>,
    ) -> Result<MediaResponse, String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaAvailability {
    Available { bytes: u64 },
    Incomplete,
    ReadError(io::ErrorKind),
}

pub struct FetchContext<'a> {
    pub cookie: Option<&'a HeaderValue>,
    pub sponsor_server: Option<&'a Url>,
}

pub trait OfflineFiles: Send + Sync {
    fn open_queue(&self) -> Result<Box<dyn QueueStore>, String>;
    fn default_path(&self) -> Result<PathBuf, String>;
    fn prepare_directory(&self, path: &Path) -> io::Result<PathBuf>;
    fn cover(&self, entry: &Entry) -> Option<PathBuf>;
    fn metadata(&self, entry: &Entry) -> io::Result<Metadata>;
    fn media(&self, entry: &Entry) -> io::Result<LocalMedia>;
    fn danmaku(&self, entry: &Entry) -> io::Result<Vec<u8>>;

    fn media_availability(&self, entry: &Entry) -> MediaAvailability;

    fn download(
        &self,
        remote: &dyn OfflineDownloads,
        entry: &Entry,
        fetch: FetchContext<'_>,
        cancelled: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<u64, String>;

    fn refresh(
        &self,
        remote: &dyn OfflineDownloads,
        entry: &Entry,
        kind: UpdateKind,
        fetch: FetchContext<'_>,
    ) -> Result<RefreshChange, String>;
}

pub enum RefreshChange {
    Metadata,
    Group(Option<Group>),
}

pub enum TransferEvent {
    Progress(Progress),
    Finished(Result<u64, String>),
}

impl Application {
    pub fn offline(&self) -> &dyn OfflineFiles {
        self.offline.as_ref()
    }

    pub fn download_offline(
        &self,
        entry: &Entry,
        sponsor_server: Option<&Url>,
        cancelled: &AtomicBool,
        mut report: impl FnMut(Progress),
    ) -> Result<u64, String> {
        let accounts = self.accounts()?;
        let cookie = download_cookie(accounts.as_ref(), entry.account)?;
        self.offline.download(
            self.remote.as_ref(),
            entry,
            FetchContext { cookie: cookie.as_ref(), sponsor_server },
            cancelled,
            &mut report,
        )
    }

    pub fn refresh_offline(
        &self,
        entry: &Entry,
        kind: UpdateKind,
        fetch: FetchContext<'_>,
    ) -> Result<RefreshChange, String> {
        self.offline.refresh(self.remote.as_ref(), entry, kind, fetch)
    }
}

fn download_cookie(
    accounts: &dyn AccountReader,
    queued_as: Option<Identity>,
) -> Result<Option<HeaderValue>, String> {
    let identity = match queued_as {
        Some(identity) => identity,
        None => accounts.selected(Purpose::Playback)?,
    };
    let (session, buvid) =
        AccountSelection::read_identity(accounts, identity, AccountScope::IncludeGuest)?
            .require_saved("下载任务的取流账号已移除，请登录原账号或重新添加任务。")?;
    Ok(account_cookie(session.as_ref(), buvid.as_ref()))
}

pub trait QueueStore: Send {
    fn entries(&self) -> &[Entry];
    fn get(&self, key: &Key) -> Option<&Entry> {
        self.entries().iter().find(|entry| entry.has_key(key))
    }
    fn enqueue(
        &mut self,
        episodes: Vec<Episode>,
        options: Options,
        account: Identity,
        root: &Path,
    ) -> Result<usize, String>;
    fn replace(&mut self, entry: Entry) -> Result<(), String>;
    fn progress(&mut self, key: &Key, progress: Progress);
    fn refresh_progress(&mut self, key: &Key);
    fn finish_removal(&mut self, key: &Key) -> Result<(), String>;
}

#[derive(Default)]
pub struct Scheduler {
    running: Option<Running>,
    next: Option<Key>,
}

struct Running {
    key: Key,
    stop: Arc<AtomicBool>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Scheduler {
    pub fn start(
        &mut self,
        queue: &mut dyn QueueStore,
    ) -> Result<Option<(Entry, Arc<AtomicBool>)>, String> {
        if self.running.is_some() {
            return Ok(None);
        }
        let next = self.next.take();
        let Some(entry) = next
            .as_ref()
            .and_then(|key| queue.get(key))
            .filter(|entry| entry.state == State::Queued)
            .or_else(|| queue.entries().iter().find(|entry| entry.state == State::Queued))
            .cloned()
        else {
            return Ok(None);
        };

        let key = entry.key();
        edit(queue, &key, |entry| entry.state = State::Downloading)?;
        let stop = Arc::new(AtomicBool::new(false));
        self.running = Some(Running { key, stop: stop.clone() });
        Ok(Some((entry, stop)))
    }

    pub fn activate(&mut self, queue: &mut dyn QueueStore, key: &Key) -> Result<bool, String> {
        let Some(entry) = queue.get(key) else {
            return Ok(false);
        };
        match entry.state {
            State::Downloading => {
                edit(queue, key, |entry| entry.state = State::Paused)?;
                self.stop(key);
                Ok(true)
            }
            State::Queued | State::Paused | State::Failed(_) => self.prioritize(queue, key),
            State::Complete | State::Removing | State::DeleteFailed(_) => Ok(false),
        }
    }

    pub fn retry_cached(&mut self, queue: &mut dyn QueueStore, key: &Key) -> Result<bool, String> {
        if !queue.get(key).is_some_and(|entry| entry.state == State::Complete) {
            return Ok(false);
        }
        self.prioritize(queue, key)
    }

    fn prioritize(&mut self, queue: &mut dyn QueueStore, key: &Key) -> Result<bool, String> {
        edit(queue, key, |entry| entry.state = State::Queued)?;
        self.next = Some(key.clone());
        Ok(true)
    }

    pub fn remove(&self, queue: &mut dyn QueueStore, key: &Key) -> Result<(), String> {
        edit(queue, key, |entry| entry.state = State::Removing)?;
        if !self.stop(key) {
            queue.finish_removal(key)?;
        }
        Ok(())
    }

    fn stop(&self, key: &Key) -> bool {
        if let Some(running) = &self.running
            && running.key == *key
        {
            running.stop.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn save_position(
        queue: &mut dyn QueueStore,
        key: &Key,
        position_ms: u64,
    ) -> Result<bool, String> {
        if queue
            .get(key)
            .is_some_and(|entry| entry.state == State::Complete && entry.position_ms != position_ms)
        {
            edit(queue, key, |entry| entry.position_ms = position_ms)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn finish(
        &mut self,
        queue: &mut dyn QueueStore,
        key: &Key,
        result: Result<u64, String>,
    ) -> Result<(), String> {
        self.running.take();
        queue.refresh_progress(key);
        if matches!(queue.get(key).map(|entry| &entry.state), Some(State::Removing)) {
            queue.finish_removal(key)
        } else {
            edit(queue, key, |entry| match result {
                Ok(duration) => {
                    entry.episode.duration_ms = duration;
                    entry.state = State::Complete;
                }
                Err(message) if entry.state == State::Downloading => {
                    entry.state = State::Failed(message)
                }
                Err(_) => {}
            })
        }
    }

    pub fn transfer_event(
        &mut self,
        queue: &mut dyn QueueStore,
        key: &Key,
        event: TransferEvent,
    ) -> Result<(), String> {
        match event {
            TransferEvent::Progress(progress) => {
                queue.progress(key, progress);
                Ok(())
            }
            TransferEvent::Finished(result) => self.finish(queue, key, result),
        }
    }

    pub fn refresh_entries(queue: &dyn QueueStore, keys: &[Key]) -> Vec<Entry> {
        keys.iter()
            .filter_map(|key| queue.get(key))
            .filter(|entry| entry.state == State::Complete)
            .cloned()
            .collect()
    }

    pub fn record_refresh(
        queue: &mut dyn QueueStore,
        key: &Key,
        change: RefreshChange,
    ) -> Result<(), String> {
        if let RefreshChange::Group(group) = change {
            return edit(queue, key, |entry| entry.episode.group = group);
        }
        Ok(())
    }
}

fn edit(queue: &mut dyn QueueStore, key: &Key, change: impl FnOnce(&mut Entry)) -> Result<(), String> {
    if let Some(mut entry) = queue.get(key).cloned() {
        change(&mut entry);
        queue.replace(entry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{Account, Buvid, Cookies, LoginMethod, Session};

    struct PlaybackAccounts {
        selected: Identity,
        sessions: Vec<Session>,
    }

    impl AccountReader for PlaybackAccounts {
        fn selected(&self, purpose: Purpose) -> Result<Identity, String> {
            assert_eq!(purpose, Purpose::Playback);
            Ok(self.selected)
        }

        fn session(&self, uid: NonZeroU64) -> Result<Option<Session>, String> {
            Ok(self
                .sessions
                .iter()
                .find(|session| session.account().mid == uid)
                .cloned())
        }

        fn buvid(&self, identity: Identity) -> Result<Option<Buvid>, String> {
            match identity {
                Identity::Saved(uid) if self.session(uid)?.is_none() => Err("未知账号".into()),
                _ => Ok(None),
            }
        }
    }

    #[test]
    fn queued_download_resolves_credentials_for_its_original_account() {
        let original = NonZeroU64::new(41).unwrap();
        let current = NonZeroU64::new(42).unwrap();
        let session = |mid, cookie| {
            Session::new(
                Account {
                    mid,
                    name: String::new(),
                    method: LoginMethod::Cookie,
                },
                Cookies::parse(cookie).unwrap(),
                None,
            )
        };
        let mut accounts = PlaybackAccounts {
            selected: Identity::Saved(current),
            sessions: vec![
                session(original, "SESSDATA=original; bili_jct=test"),
                session(current, "SESSDATA=current; bili_jct=test"),
            ],
        };
        assert_eq!(
            download_cookie(&accounts, Some(Identity::Saved(original)))
                .unwrap()
                .unwrap(),
            "SESSDATA=original; bili_jct=test"
        );
        assert_eq!(
            download_cookie(&accounts, None).unwrap().unwrap(),
            "SESSDATA=current; bili_jct=test"
        );
        assert!(download_cookie(&accounts, Some(Identity::Guest)).unwrap().is_none());

        accounts.sessions.retain(|session| session.account().mid == current);
        assert!(
            download_cookie(&accounts, Some(Identity::Saved(original)))
                .unwrap_err()
                .contains("已移除")
        );
    }
}
