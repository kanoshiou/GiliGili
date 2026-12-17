use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use reqwest::{StatusCode, blocking::Response, header};
use sha2::{Digest, Sha256};

use super::{DownloadError, DownloadOutcome, DownloadProgress, Package, verify_digest};
use crate::media_http::is_identity;

const WORKERS: usize = 8;
const PART_SIZE: u64 = 2 * 1024 * 1024;
const ATTEMPTS: usize = 4;
const PART_TIMEOUT: Duration = Duration::from_secs(20);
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
    Single,
}

impl From<io::Error> for DownloadError {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

pub(super) fn matches_range(response: &Response, range: Range<u64>, total: u64) -> bool {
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
    failures: usize,
}

enum Attempt {
    Complete,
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
    package: &Package,
    cache: &Cache,
    output: &mut File,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(DownloadProgress),
    open: impl Fn(&str, Duration) -> Result<Response, String> + Sync,
) -> Result<Transfer, DownloadError> {
    let size = package.size;
    let mut queue = VecDeque::new();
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
            queue.push_back(Part { path, range: start + len..end, failures: 0 });
        }
    }
    progress(DownloadProgress::Starting { received });
    let result = transfer(queue, size, cancelled, progress, open, received)?;
    if let Some(result) = result {
        return Ok(result);
    }
    progress(DownloadProgress::Verifying);
    assemble(package, cache, output, cancelled)
}

fn transfer(
    mut queue: VecDeque<Part>,
    size: u64,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(DownloadProgress),
    open: impl Fn(&str, Duration) -> Result<Response, String> + Sync,
    mut received: u64,
) -> Result<Option<Transfer>, DownloadError> {
    let total = AtomicU64::new(received);
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let scheduler = thread::current();
        let mut active = Vec::with_capacity(WORKERS);
        let mut window = Window { limit: 4, successes: 0 };
        let mut ready = Instant::now();
        let result = (|| {
            loop {
                if cancelled() {
                    return Ok::<_, DownloadError>(Some(Transfer::Finished(DownloadOutcome::Cancelled)));
                }
                let next = total.load(Ordering::Relaxed);
                if next != received {
                    received = next;
                    progress(DownloadProgress::Downloading { received });
                    continue;
                }
                if active.is_empty() && queue.is_empty() {
                    return Ok(None);
                }
                while active.len() < window.limit && Instant::now() >= ready {
                    let Some(mut part) = queue.pop_front() else { break };
                    let (open, total, stop, scheduler) = (&open, &total, &stop, scheduler.clone());
                    active.push(thread::Builder::new().spawn_scoped(scope, move || {
                        let result = fetch_part(&mut part, size, open, stop, total);
                        scheduler.unpark();
                        (part, result)
                    })?);
                }
                let Some(index) = active.iter().position(thread::ScopedJoinHandle::is_finished) else {
                    thread::park_timeout(CANCEL_INTERVAL);
                    continue;
                };
                let (mut part, result) = active
                    .swap_remove(index)
                    .join()
                    .map_err(|_| DownloadError::Source("下载线程已停止。".into()))?;
                match result? {
                    Attempt::Complete => window.record(true),
                    Attempt::Unsupported => return Ok(Some(Transfer::Single)),
                    Attempt::Failed(message) => return Err(DownloadError::Source(message)),
                    Attempt::Retry(delay) => {
                        window.record(false);
                        part.failures += 1;
                        if part.failures >= ATTEMPTS
                            || delay.is_some_and(|d| d > Duration::from_secs(30))
                        {
                            return Err(DownloadError::Source("下载中断，请稍后重试。".into()));
                        }
                        let backoff = Duration::from_millis(500 << (part.failures - 1));
                        ready = ready.max(Instant::now() + backoff.max(delay.unwrap_or_default()));
                        queue.push_front(part);
                    }
                }
            }
        })();
        stop.store(true, Ordering::Relaxed);
        result
    })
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
    part: &mut Part,
    size: u64,
    open: &impl Fn(&str, Duration) -> Result<Response, String>,
    stop: &AtomicBool,
    total: &AtomicU64,
) -> io::Result<Attempt> {
    let range = &mut part.range;
    let initial = range.start;
    let header = format!("bytes={}-{}", range.start, range.end - 1);
    let Ok(mut response) = open(&header, PART_TIMEOUT) else {
        return Ok(Attempt::Retry(None));
    };
    let status = response.status();
    if status == StatusCode::OK {
        return Ok(Attempt::Unsupported);
    }
    if status.is_server_error()
        || matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT)
    {
        return Ok(Attempt::Retry(super::super::network::retry_after(response.headers())));
    }
    if !matches_range(&response, range.clone(), size) {
        return Ok(Attempt::Failed(format!("分片响应无效（{status}）。")));
    }
    let mut file = File::options().create(true).append(true).open(&part.path)?;
    let mut buffer = [0; BUFFER_SIZE];
    while !stop.load(Ordering::Relaxed) {
        let Ok(n) = response.read(&mut buffer) else { break };
        if n == 0 {
            break;
        }
        if n as u64 > range.end - range.start {
            return Ok(Attempt::Failed("分片大小无效。".into()));
        }
        file.write_all(&buffer[..n])?;
        total.fetch_add(n as u64, Ordering::Relaxed);
        range.start += n as u64;
        if range.is_empty() {
            return Ok(Attempt::Complete);
        }
        if range.start - initial >= BUFFER_SIZE as u64 {
            part.failures = 0;
        }
    }
    Ok(Attempt::Retry(None))
}

#[cfg(test)]
mod tests;
