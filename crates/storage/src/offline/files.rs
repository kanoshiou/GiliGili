use std::{
    fs::{self, File},
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use app_core::{
    download::{OfflineDownloads, Quality, Track},
    offline::{
        DownloadBandwidth, Entry, FetchContext, Kind, MediaAvailability, MediaContent, MediaResponse,
        MediaTransport, Metadata, OfflineFiles, Options, Progress, QueueStore, RefreshChange,
        UpdateKind,
    },
};
use media_core::source::{LocalMedia, LocalTracks};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use crate::paths::data_dir;

use super::{LocalFiles, Queue, default_path};

const DANMAKU_FILE: &str = "danmaku.pb";
const INFO_FILE: &str = "info.json";
const COVER_FILE: &str = "cover.img";
const TRANSFER: &str = "transfer.json";
const MEDIA: &str = "media.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Piece {
    identity: String,
    size: Option<u64>,
    etag: Option<String>,
    pub duration_ms: u64,
}

impl Piece {
    fn matches(&self, previous: &Self) -> bool {
        self.identity == previous.identity
            && self.size.is_some()
            && self.size == previous.size
            && self.etag == previous.etag
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Files {
    video: Vec<Piece>,
    audio: Option<Piece>,
    pub duration_ms: u64,
}

impl Files {
    fn piece_mut(&mut self, index: usize) -> io::Result<&mut Piece> {
        let piece = if index == self.video.len() {
            self.audio.as_mut()
        } else {
            self.video.get_mut(index)
        };
        piece.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "缺少对应的离线媒体轨道"))
    }

    fn tracks<'a>(&'a self, directory: &'a Path) -> impl Iterator<Item = (PathBuf, &'a Piece)> {
        self.video
            .iter()
            .enumerate()
            .map(move |(index, track)| (video_path(directory, index), track))
            .chain(self.audio.iter().map(|track| (audio_path(directory), track)))
    }
}

fn video_path(directory: &Path, index: usize) -> PathBuf {
    directory.join(format!("video-{index}.mp4"))
}

fn audio_path(directory: &Path) -> PathBuf {
    directory.join("audio.m4a")
}

fn size(path: &Path) -> u64 {
    path.metadata()
        .ok()
        .filter(|info| info.is_file())
        .map_or(0, |info| info.len())
}

pub(super) fn completed(directory: &Path, kind: Kind) -> io::Result<Option<Files>> {
    let Some(files): Option<Files> = read_json(&directory.join(MEDIA))? else {
        return Ok(None);
    };
    let has_tracks = match kind {
        Kind::Video => !files.video.is_empty(),
        Kind::Audio => files.video.is_empty() && files.audio.is_some(),
    };
    if !has_tracks {
        return Ok(None);
    }
    for (path, part) in files.tracks(directory) {
        let info = match path.metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !info.is_file() || info.len() == 0 || Some(info.len()) != part.size {
            return Ok(None);
        }
        match File::open(path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(files))
}

pub(super) fn progress(directory: &Path) -> io::Result<Progress> {
    let files: Option<Files> = match read_json(&directory.join(MEDIA))? {
        Some(files) => Some(files),
        None => read_json(&directory.join(TRANSFER))?,
    };
    Ok(files.map_or_else(Progress::default, |files| stats(directory, &files)))
}

fn stats(directory: &Path, files: &Files) -> Progress {
    files
        .tracks(directory)
        .fold(Progress { bytes: 0, total: Some(0) }, |mut progress, (path, part)| {
            progress.bytes = progress.bytes.saturating_add(size(&path));
            progress.total = progress
                .total
                .zip(part.size)
                .map(|(total, size)| total.saturating_add(size));
            progress
        })
}

impl LocalFiles {
    fn checked_media(&self, entry: &Entry, directory: &Path) -> io::Result<(Files, Metadata)> {
        let files = completed(directory, entry.options.kind())?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "缓存媒体文件不完整。"))?;
        Ok((files, self.metadata(entry)?))
    }
}

impl OfflineFiles for LocalFiles {
    fn open_queue(&self) -> Result<Box<dyn QueueStore>, String> {
        Ok(Box::new(Queue::open(&data_dir()?)?))
    }

    fn default_path(&self) -> Result<PathBuf, String> {
        data_dir().map(|directory| default_path(&directory))
    }

    fn prepare_directory(&self, path: &Path) -> io::Result<PathBuf> {
        fs::create_dir_all(path)?;
        let directory = path.canonicalize()?;
        if let Ok(cache) = crate::paths::http_cache_dir()
            && let Ok(cache) = cache.canonicalize()
            && directory.starts_with(cache)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "不能将 HTTP 缓存目录用作离线下载目录。",
            ));
        }
        NamedTempFile::new_in(&directory)?;
        Ok(directory)
    }

    fn cover(&self, entry: &Entry) -> Option<PathBuf> {
        let path = entry.directory().join(COVER_FILE);
        path.is_file().then_some(path)
    }

    fn metadata(&self, entry: &Entry) -> io::Result<Metadata> {
        Ok(read_json(&entry.directory().join(INFO_FILE))?.unwrap_or_default())
    }

    fn danmaku(&self, entry: &Entry) -> io::Result<Vec<u8>> {
        fs::read(entry.directory().join(DANMAKU_FILE))
    }

    fn media(&self, entry: &Entry) -> io::Result<LocalMedia> {
        let directory = entry.directory();
        let kind = entry.options.kind();
        let (files, metadata) = self.checked_media(entry, &directory)?;
        let audio = audio_path(&directory);
        let tracks = match kind {
            Kind::Audio => LocalTracks::Audio(audio),
            Kind::Video => LocalTracks::Video {
                parts: files
                    .video
                    .iter()
                    .enumerate()
                    .map(|(index, part)| (video_path(&directory, index), part.duration_ms))
                    .collect(),
                audio: files.audio.map(|_| audio),
            },
        };
        Ok(LocalMedia { tracks, volume: metadata.volume })
    }

    fn media_availability(&self, entry: &Entry) -> MediaAvailability {
        match self.checked_media(entry, &entry.directory()) {
            Ok((files, _)) => MediaAvailability::Available {
                bytes: files
                    .video
                    .iter()
                    .chain(&files.audio)
                    .filter_map(|track| track.size)
                    .fold(0, u64::saturating_add),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => MediaAvailability::Incomplete,
            Err(error) => MediaAvailability::ReadError(error.kind()),
        }
    }

    fn download(
        &self,
        api: &dyn OfflineDownloads,
        entry: &Entry,
        FetchContext { cookie, sponsor_server }: FetchContext<'_>,
        bandwidth: &DownloadBandwidth,
        cancelled: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<u64, String> {
        let directory = entry.directory();
        if let Some(files) = completed(&directory, entry.options.kind()).map_err(io_error)? {
            return Ok(files.duration_ms);
        }
        if cancelled.load(Ordering::Relaxed) {
            return Err("下载已停止。".into());
        }
        fs::create_dir_all(&directory).map_err(io_error)?;
        let streams = api
            .download_streams(&entry.episode, entry.options.request_quality(), cookie)
            .map_err(|error| error.to_string())?;
        let (video, audio) = match entry.options {
            Options::Video { video, audio, .. } => {
                let video = choose(&streams.video, video, "画质")?;
                let audio = match audio {
                    Some(id) => Some(choose(&streams.audio, id, "音质")?),
                    None => streams.audio.first(),
                };
                (video.tracks.as_slice(), audio.and_then(|quality| quality.tracks.first()))
            }
            Options::Audio { audio_quality } => {
                let audio = choose(&streams.audio, audio_quality, "音质")?;
                (&[][..], audio.tracks.first())
            }
        };
        let remote = video.iter().chain(audio);
        let transport = Transfer {
            transport: api.media_transport(),
            bandwidth,
            referer: &streams.referer,
            cancelled,
        };
        let journal = directory.join(TRANSFER);
        let previous: Option<Files> = read_json(&journal).map_err(io_error)?;
        let previous = match previous {
            Some(files) => Some(files),
            None => read_json(&directory.join(MEDIA)).map_err(io_error)?,
        };
        let old = previous
            .as_ref()
            .map(|files| {
                files
                    .tracks(&directory)
                    .map(|(path, part)| (path, part.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut pieces = remote
            .clone()
            .enumerate()
            .map(|(index, track)| {
                let previous = old.get(index).filter(|(path, _)| size(path) > 0).map(|(_, part)| part);
                transport.piece(track, previous)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut files = Files {
            audio: audio.and_then(|_| pieces.pop()),
            video: pieces,
            duration_ms: if streams.duration_ms > 0 {
                streams.duration_ms
            } else {
                entry.episode.duration_ms
            },
        };
        for (path, piece) in files.tracks(&directory) {
            let same = old
                .iter()
                .any(|(old_path, old)| old_path == &path && piece.matches(old));
            if path.exists() && (!same || piece.size.is_some_and(|size| self::size(&path) > size)) {
                fs::remove_file(path).map_err(io_error)?;
            }
        }
        for (path, _) in old {
            if !files.tracks(&directory).any(|(current, _)| current == path) {
                fs::remove_file(&path).or_else(missing).map_err(io_error)?;
            }
        }
        fs::remove_file(directory.join(MEDIA))
            .or_else(missing)
            .map_err(io_error)?;
        write_json(&journal, &files).map_err(io_error)?;
        let mut progress = stats(&directory, &files);
        report(progress);
        let mut reported = Instant::now();
        let mut track_progress = |change: i128| {
            progress.bytes = u64::try_from(i128::from(progress.bytes) + change).unwrap_or(0);
            if reported.elapsed() >= Duration::from_millis(150) {
                report(progress);
                reported = Instant::now();
            }
        };
        for (index, track) in remote.enumerate() {
            let path = if index < files.video.len() {
                video_path(&directory, index)
            } else {
                audio_path(&directory)
            };
            let mut piece = files.piece_mut(index).map_err(io_error)?.clone();
            piece.size =
                Some(transport.fetch(track, &path, &mut piece, &mut track_progress, |piece| {
                    *files.piece_mut(index)? = piece.clone();
                    write_json(&journal, &files)
                })?);
            *files.piece_mut(index).map_err(io_error)? = piece;
        }
        write_json(&journal, &files).map_err(io_error)?;
        report(stats(&directory, &files));
        transport.check()?;

        let mut episode = entry.episode.clone();
        episode.duration_ms = files.duration_ms;
        let mut info = Metadata {
            volume: streams.volume,
            clips: streams.clips,
            ..Metadata::default()
        };
        if let Some(url) = &episode.cover {
            let result = api
                .cover(url)
                .map_err(|error| error.to_string())
                .and_then(|bytes| write_file(&directory.join(COVER_FILE), &bytes).map_err(io_error));
            warn(&mut info, "封面", result);
        }
        if let Options::Video { play_info, .. } = entry.options {
            transport.check()?;
            let result = api
                .download_danmaku(&episode, cookie)
                .map_err(|error| error.to_string())
                .and_then(|bytes| write_file(&directory.join(DANMAKU_FILE), &bytes).map_err(io_error));
            warn(&mut info, "弹幕", result);
            transport.check()?;
            if episode.episode_id.is_none()
                && let Some(server) = sponsor_server
            {
                let result = api
                    .download_sponsor(server, &episode)
                    .map(|clips| info.clips = clips)
                    .map_err(|error| error.to_string());
                warn(&mut info, "空降片段", result);
            }
            transport.check()?;
            if play_info {
                let result = api
                    .download_play_info(&episode, cookie)
                    .map(|play| {
                        info.subtitles = play.subtitles;
                        info.chapters = play.chapters;
                    })
                    .map_err(|error| error.to_string());
                warn(&mut info, "字幕和分段信息", result);
            }
        }
        transport.check()?;
        write_json(&directory.join(INFO_FILE), &info).map_err(io_error)?;
        fs::rename(&journal, directory.join(MEDIA)).map_err(io_error)?;
        Ok(files.duration_ms)
    }

    fn refresh(
        &self,
        api: &dyn OfflineDownloads,
        entry: &Entry,
        kind: UpdateKind,
        FetchContext { cookie, sponsor_server }: FetchContext<'_>,
    ) -> Result<RefreshChange, String> {
        let episode = &entry.episode;
        let directory = entry.directory();
        let info_path = directory.join(INFO_FILE);
        let mut info = self.metadata(entry).map_err(io_error)?;
        let mut change = RefreshChange::Metadata;
        match kind {
            UpdateKind::Danmaku => {
                let bytes = api
                    .download_danmaku(episode, cookie)
                    .map_err(|error| error.to_string())?;
                write_file(&directory.join(DANMAKU_FILE), &bytes).map_err(io_error)?;
            }
            UpdateKind::Sponsor if episode.episode_id.is_none() => {
                let server = sponsor_server.ok_or("尚未配置空降助手服务器地址。")?;
                info.clips = api
                    .download_sponsor(server, episode)
                    .map_err(|error| error.to_string())?;
            }
            UpdateKind::Sponsor | UpdateKind::Volume => {
                let streams = api
                    .download_streams(episode, entry.options.request_quality(), cookie)
                    .map_err(|error| error.to_string())?;
                if kind == UpdateKind::Volume {
                    info.volume = streams.volume;
                } else {
                    info.clips = streams.clips;
                }
            }
            UpdateKind::Group => {
                change = RefreshChange::Group(
                    api.download_group(episode, cookie).map_err(|error| error.to_string())?,
                );
            }
            UpdateKind::PlayInfo => {
                let play = api
                    .download_play_info(episode, cookie)
                    .map_err(|error| error.to_string())?;
                info.subtitles = play.subtitles;
                info.chapters = play.chapters;
            }
        }
        info.warnings.retain(|warning| !warning.starts_with(kind.label()));
        write_json(&info_path, &info).map_err(io_error)?;
        Ok(change)
    }
}

fn choose<'a>(qualities: &'a [Quality], id: u32, label: &str) -> Result<&'a Quality, String> {
    qualities
        .iter()
        .find(|quality| quality.id == id && !quality.tracks.is_empty())
        .ok_or_else(|| format!("此分集没有所选{label}（{id}）。"))
}

fn warn(info: &mut Metadata, label: &str, result: Result<(), String>) {
    if let Err(error) = result {
        info.warnings.push(format!("{label}：{error}"));
    }
}

fn io_error(error: io::Error) -> String {
    format!("无法读写缓存文件。{error}")
}

fn missing(error: io::Error) -> io::Result<()> {
    if error.kind() == io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

struct Transfer<'a> {
    transport: Box<dyn MediaTransport>,
    bandwidth: &'a DownloadBandwidth,
    referer: &'a str,
    cancelled: &'a AtomicBool,
}

enum TransferError {
    Remote(String),
    Disk(io::Error),
}

impl From<String> for TransferError {
    fn from(error: String) -> Self {
        Self::Remote(error)
    }
}

impl From<io::Error> for TransferError {
    fn from(error: io::Error) -> Self {
        Self::Disk(error)
    }
}

impl Transfer<'_> {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err("下载已停止。".into())
        } else {
            Ok(())
        }
    }

    fn request(&self, url: &str, start: u64, end: Option<u64>) -> Result<MediaResponse, String> {
        self.check()?;
        self.transport.request(url, self.referer, start, end)
    }

    fn piece(&self, track: &Track, previous: Option<&Piece>) -> Result<Piece, String> {
        let mut last = "没有可用的媒体地址。".to_owned();
        let mut first = None;
        for url in &track.urls {
            match self.request(url, 0, Some(0)) {
                Ok(response) => {
                    let piece = Piece {
                        identity: track.identity.clone(),
                        size: response.content.size().or(track.size),
                        etag: response.etag,
                        duration_ms: track.duration_ms,
                    };
                    if previous.is_none_or(|previous| piece.matches(previous)) {
                        return Ok(piece);
                    }
                    first.get_or_insert(piece);
                }
                Err(error) => last = error,
            }
            self.check()?;
        }
        first.ok_or(last)
    }

    fn fetch(
        &self,
        track: &Track,
        path: &Path,
        expected: &mut Piece,
        report: &mut impl FnMut(i128),
        mut save: impl FnMut(&Piece) -> io::Result<()>,
    ) -> Result<u64, String> {
        let mut offset = size(path);
        if expected.size == Some(offset) && offset > 0 {
            return Ok(offset);
        }
        let mut file = File::options().create(true).append(true).open(path).map_err(io_error)?;
        loop {
            let mut last = "没有可用的媒体地址。".to_owned();
            let mut advanced = false;
            for url in &track.urls {
                self.check()?;
                match self.receive(url, &mut file, &mut offset, expected, report, &mut save) {
                    Ok(true) => {
                        file.sync_all().map_err(io_error)?;
                        return (offset > 0).then_some(offset).ok_or_else(|| "媒体文件为空。".into());
                    }
                    Ok(false) => {
                        advanced = true;
                        break;
                    }
                    Err(TransferError::Remote(error)) => last = error,
                    Err(TransferError::Disk(error)) => return Err(io_error(error)),
                }
            }
            if !advanced {
                return Err(last);
            }
        }
    }

    fn receive(
        &self,
        url: &str,
        file: &mut File,
        offset: &mut u64,
        expected: &mut Piece,
        report: &mut impl FnMut(i128),
        save: &mut impl FnMut(&Piece) -> io::Result<()>,
    ) -> Result<bool, TransferError> {
        let mut response = self.request(url, *offset, None)?;
        let total = response.content.size();
        let received_tag = response.etag.as_deref();
        if matches!((expected.size, total), (Some(expected), Some(total)) if expected != total)
            || (matches!(response.content, MediaContent::Partial { .. })
                && *offset > 0
                && expected
                    .etag
                    .as_deref()
                    .is_some_and(|expected| received_tag != Some(expected)))
        {
            return Err(TransferError::Remote("媒体内容在下载期间发生变化。".into()));
        }
        let target = if let MediaContent::Partial { start, end, .. } = response.content {
            if start != *offset {
                return Err(TransferError::Remote("服务器返回的媒体起始位置有误。".into()));
            }
            Some(end + 1)
        } else {
            if *offset > 0 {
                file.set_len(0)?;
                report(-i128::from(*offset));
                *offset = 0;
            }
            total.or(expected.size)
        };
        if *offset == 0 && expected.etag.as_deref() != received_tag {
            expected.etag = received_tag.map(str::to_owned);
            save(expected)?;
        }
        let mut buffer = [0; 64 * 1024];
        loop {
            self.check()?;
            let start = Instant::now();
            let len = response
                .body
                .read(&mut buffer)
                .map_err(|error| format!("媒体下载中断。{error}"))?;
            if len == 0 {
                break;
            }
            let next = offset.saturating_add(len as u64);
            if target.is_some_and(|target| next > target) {
                return Err(TransferError::Remote("服务器返回了超出范围的媒体数据。".into()));
            }
            file.write_all(&buffer[..len])?;
            *offset = next;
            report(len as i128);
            self.bandwidth.pace(start, len, self.cancelled);
        }
        if target.is_some_and(|target| *offset != target) {
            return Err(TransferError::Remote("收到的媒体数据不完整。".into()));
        }
        Ok(total.or(expected.size).is_none_or(|total| *offset == total))
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match File::open(path) {
        Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write_atomic(path, |file| serde_json::to_writer(file, value).map_err(io::Error::from))
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic(path, |file| file.write_all(bytes))
}

fn write_atomic(
    path: &Path,
    write: impl FnOnce(&mut NamedTempFile) -> io::Result<()>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "离线文件路径没有父目录"))?;
    let mut file = NamedTempFile::new_in(directory)?;
    write(&mut file)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
