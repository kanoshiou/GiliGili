use std::{
    fs::{self, File},
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, mpsc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use reqwest::{StatusCode, blocking::Response, header};
use sha2::{Digest, Sha256};

use super::{DownloadError, DownloadOutcome, DownloadProgress, Package, Source, verify_digest};
use crate::media_http::is_identity;

const WORKERS: usize = 8;
const PART_SIZE: u64 = 2 * 1024 * 1024;
const ATTEMPTS: usize = 4;
const PART_TIMEOUT: Duration = Duration::from_secs(20);
const RACE_AFTER: Duration = Duration::from_secs(1);
const CANCEL_INTERVAL: Duration = Duration::from_millis(100);
const BUFFER_SIZE: usize = 64 * 1024;

pub(super) struct Cache {
    dir: PathBuf,
    _lock: File,
}

impl Cache {
    pub(super) fn open(root: &Path, package: &Package) -> io::Result<Self> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("download.lock"))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < PART_TIMEOUT => {
                    thread::sleep(CANCEL_INTERVAL)
                }
                Err(error) => return Err(error.into()),
            }
        }
        let parent = root.join("parts");
        fs::create_dir_all(&parent)?;
        let hash: String = package.sha256.iter().map(|b| format!("{b:02x}")).collect();
        let dir = parent.join(format!("{hash}-{}-{PART_SIZE}", package.size));
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            if entry.path() != dir && entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            }
        }
        fs::create_dir_all(&dir)?;
        Ok(Self { dir, _lock: lock })
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        fs::remove_dir_all(&self.dir)
    }

    fn part(&self, start: u64) -> PathBuf {
        self.dir.join(start.to_string())
    }
}

pub(super) enum Transfer {
    Finished(DownloadOutcome),
    Single(Vec<usize>),
}

impl From<io::Error> for DownloadError {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

fn matches_range(response: &Response, range: Range<u64>, total: u64) -> bool {
    let expected = format!("bytes {}-{}/{total}", range.start, range.end - 1);
    response.status() == StatusCode::PARTIAL_CONTENT
        && is_identity(response.headers())
        && response
            .headers()
            .get(header::CONTENT_RANGE)
            .map(|value| value.as_bytes())
            == Some(expected.as_bytes())
        && response
            .content_length()
            .is_none_or(|size| size == range.end - range.start)
}

struct Part {
    path: PathBuf,
    range: Range<u64>,
    file: Option<File>,
    active: Vec<usize>,
    started: Instant,
    raced: bool,
    complete: Arc<AtomicBool>,
}

impl Part {
    fn append(&mut self, offset: u64, bytes: &[u8]) -> io::Result<u64> {
        let skip = (self.range.start - offset) as usize;
        if skip >= bytes.len() {
            return Ok(0);
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => self
                .file
                .insert(File::options().create(true).append(true).open(&self.path)?),
        };
        let bytes = &bytes[skip..];
        file.write_all(bytes)?;
        self.range.start += bytes.len() as u64;
        if self.range.is_empty() {
            self.file = None;
            self.complete.store(true, Ordering::Relaxed);
        }
        Ok(bytes.len() as u64)
    }
}

enum Event {
    Bytes(u64, Vec<u8>),
    Done(Attempt),
}

enum Attempt {
    Complete,
    Superseded,
    Unsupported,
    Failed(String),
    Retry(Option<Duration>),
}

struct Window {
    limit: usize,
    successes: usize,
}

impl Window {
    fn record(&mut self, success: bool) {
        if !success {
            self.limit = (self.limit / 2).max(1);
            self.successes = 0;
        } else {
            self.successes += 1;
            if self.successes >= self.limit {
                self.limit = (self.limit + 1).min(WORKERS);
                self.successes = 0;
            }
        }
    }
}

pub(super) fn download(
    sources: &[Source],
    package: &Package,
    cache: &Cache,
    output: &mut File,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(DownloadProgress),
    open: impl Fn(&Source, &str, Duration) -> Result<Response, String> + Send + Sync + 'static,
) -> Result<Transfer, DownloadError> {
    let size = package.size;
    let mut parts = Vec::new();
    let mut received = 0;
    for start in (0..size).step_by(PART_SIZE as usize) {
        let end = (start + PART_SIZE).min(size);
        let path = cache.part(start);
        let len = match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && m.len() <= end - start => m.len(),
            Ok(m) if m.is_file() => {
                File::create(&path)?;
                0
            }
            Ok(_) => return Err(io::Error::other("分片缓存无效。").into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        received += len;
        if start + len < end {
            parts.push(Part {
                path,
                range: start + len..end,
                file: None,
                active: Vec::new(),
                started: Instant::now(),
                raced: false,
                complete: Arc::default(),
            });
        }
    }
    progress(DownloadProgress::Starting { received });
    let result = transfer(sources, parts, size, cancelled, progress, open, received)?;
    if let Some(result) = result {
        return Ok(result);
    }
    progress(DownloadProgress::Verifying);
    assemble(package, cache, output, cancelled)
}

struct Lane {
    window: Window,
    active: usize,
    failures: usize,
    ready: Option<Instant>,
}

impl Lane {
    fn new() -> Self {
        Self {
            window: Window { limit: 1, successes: 0 },
            active: 0,
            failures: 0,
            ready: Some(Instant::now()),
        }
    }

    fn retry(&mut self, delay: Option<Duration>) {
        self.window.record(false);
        self.failures += 1;
        if self.failures >= ATTEMPTS || delay.is_some_and(|d| d > Duration::from_secs(30)) {
            self.ready = None;
        } else if let Some(ready) = &mut self.ready {
            let backoff = Duration::from_millis(500 << (self.failures - 1));
            *ready = (*ready).max(Instant::now() + backoff.max(delay.unwrap_or_default()));
        }
    }
}

fn assignment(lanes: &[Lane], parts: &[Part]) -> Option<(usize, usize)> {
    let now = Instant::now();
    let pending = parts
        .iter()
        .position(|part| !part.range.is_empty() && part.active.is_empty());
    lanes
        .iter()
        .enumerate()
        .filter(|(_, lane)| {
            lane.active < lane.window.limit && lane.ready.is_some_and(|ready| ready <= now)
        })
        .filter_map(|(source, _)| {
            let index = pending.or_else(|| {
                parts.iter().position(|part| {
                    !part.range.is_empty()
                        && !part.raced
                        && !part.active.contains(&source)
                        && now.duration_since(part.started) >= RACE_AFTER
                })
            })?;
            Some((source, index))
        })
        .min_by_key(|&(source, _)| lanes[source].active)
}

fn transfer(
    sources: &[Source],
    mut parts: Vec<Part>,
    size: u64,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(DownloadProgress),
    open: impl Fn(&Source, &str, Duration) -> Result<Response, String> + Send + Sync + 'static,
    mut received: u64,
) -> Result<Option<Transfer>, DownloadError> {
    let mut lanes: Vec<_> = sources.iter().map(|_| Lane::new()).collect();
    let mut single = Vec::new();
    let mut failures = Vec::new();
    let open = Arc::new(open);
    let (tx, rx) = mpsc::sync_channel(WORKERS);
    let mut schedule = Instant::now();
    loop {
        if cancelled() {
            return Ok(Some(Transfer::Finished(DownloadOutcome::Cancelled)));
        }
        if received == size {
            return Ok(None);
        }
        let mut running = lanes.iter().map(|lane| lane.active).sum::<usize>();
        while running < WORKERS && Instant::now() >= schedule {
            let Some((i, j)) = assignment(&lanes, &parts) else {
                schedule = Instant::now() + CANCEL_INTERVAL;
                break;
            };
            let part = &mut parts[j];
            if part.active.is_empty() {
                part.started = Instant::now();
            } else {
                part.raced = true;
            }
            part.active.push(i);
            lanes[i].active += 1;
            running += 1;
            let range = part.range.clone();
            let source = sources[i].clone();
            let open = open.clone();
            let tx = tx.clone();
            let complete = part.complete.clone();
            thread::Builder::new().spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fetch_part(
                        range,
                        size,
                        |header| open(&source, header, PART_TIMEOUT),
                        |offset, bytes| {
                            !complete.load(Ordering::Relaxed)
                                && tx.send((i, j, Event::Bytes(offset, bytes))).is_ok()
                        },
                    )
                }))
                .unwrap_or_else(|_| Attempt::Failed("下载线程已停止。".into()));
                let _ = tx.send((i, j, Event::Done(result)));
            })?;
        }
        if running == 0 && lanes.iter().all(|lane| lane.ready.is_none()) {
            if !single.is_empty() {
                return Ok(Some(Transfer::Single(single)));
            }
            return Err(DownloadError::Source(failures.join(" ")));
        }
        let Ok((i, j, event)) = rx.recv_timeout(CANCEL_INTERVAL) else {
            continue;
        };
        let part = &mut parts[j];
        let result = match event {
            Event::Bytes(offset, bytes) => {
                let written = part.append(offset, &bytes)?;
                if written != 0 {
                    received += written;
                    progress(DownloadProgress::Downloading { received });
                }
                continue;
            }
            Event::Done(result) => result,
        };
        schedule = Instant::now();
        part.active.retain(|&source| source != i);
        let lane = &mut lanes[i];
        lane.active -= 1;
        match result {
            Attempt::Complete => {
                lane.window.record(true);
                lane.failures = 0;
            }
            Attempt::Superseded => {}
            Attempt::Unsupported => {
                lane.ready = None;
                if !single.contains(&i) {
                    single.push(i);
                }
            }
            Attempt::Failed(message) => {
                lane.ready = None;
                failures.push(format!("{}：{message}", sources[i].name()));
            }
            Attempt::Retry(delay) => {
                lane.retry(delay);
                if lane.ready.is_none() {
                    failures.push(format!("{}：下载中断，请稍后重试。", sources[i].name()));
                }
            }
        }
    }
}

fn assemble(
    package: &Package,
    cache: &Cache,
    output: &mut File,
    cancelled: &dyn Fn() -> bool,
) -> Result<Transfer, DownloadError> {
    let size = package.size;
    let mut hash = Sha256::new();
    let mut buffer = [0; BUFFER_SIZE];
    for start in (0..size).step_by(PART_SIZE as usize) {
        let mut part = File::open(cache.part(start))?;
        loop {
            if cancelled() {
                return Ok(Transfer::Finished(DownloadOutcome::Cancelled));
            }
            let n = part.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            output.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
        }
    }
    let verified = verify_digest(hash, package);
    if verified.is_err() {
        cache.clear()?;
        fs::create_dir(&cache.dir)?;
    }
    verified.map(Transfer::Finished)
}

fn fetch_part(
    mut range: Range<u64>,
    size: u64,
    open: impl FnOnce(&str) -> Result<Response, String>,
    send: impl Fn(u64, Vec<u8>) -> bool,
) -> Attempt {
    let header = format!("bytes={}-{}", range.start, range.end - 1);
    let Ok(mut response) = open(&header) else {
        return Attempt::Retry(None);
    };
    let status = response.status();
    if status == StatusCode::OK {
        return Attempt::Unsupported;
    }
    if status.is_server_error()
        || matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT)
    {
        return Attempt::Retry(super::super::network::retry_after(response.headers()));
    }
    if !matches_range(&response, range.clone(), size) {
        return Attempt::Failed(format!("分片响应无效（{status}）。"));
    }
    let mut buffer = [0; BUFFER_SIZE];
    while !range.is_empty() {
        let Ok(n) = response.read(&mut buffer) else {
            return Attempt::Retry(None);
        };
        if n == 0 {
            return Attempt::Retry(None);
        }
        if n as u64 > range.end - range.start {
            return Attempt::Failed("分片大小无效。".into());
        }
        if !send(range.start, buffer[..n].to_vec()) {
            return Attempt::Superseded;
        }
        range.start += n as u64;
    }
    Attempt::Complete
}

#[cfg(test)]
mod tests;
