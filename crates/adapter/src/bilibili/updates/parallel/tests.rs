use std::{
    cell::Cell,
    io::{BufRead, BufReader},
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;
use super::super::{download_package, tests::with_staging};

fn download_source(
    package: &Package,
    cache: &Cache,
    output: &mut File,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(DownloadProgress),
    open: impl Fn(Option<&str>, Duration) -> Result<Response, String> + Send + Sync + 'static,
) -> Result<DownloadOutcome, String> {
    download_package(
        &[Source::GitHub(package.url.clone())],
        package,
        cache,
        output,
        cancelled,
        progress,
        move |_, range, timeout| open(range, timeout),
    )
}

fn fixture() -> (Package, Vec<u8>) {
    let size = PART_SIZE + 17;
    let mut data = vec![42; size as usize];
    data[PART_SIZE as usize..].fill(13);
    let package = Package {
        url: "https://example.com/package".parse().unwrap(),
        size,
        sha256: Sha256::digest(&data).into(),
    };
    (package, data)
}

fn partial(data: &[u8], header: &str) -> Response {
    let range = header.strip_prefix("bytes=").unwrap();
    let (start, end) = range.split_once('-').unwrap();
    let bytes = &data[start.parse::<usize>().unwrap()..=end.parse::<usize>().unwrap()];
    http::Response::builder()
        .status(206)
        .header(header::CONTENT_RANGE, format!("bytes {range}/{}", data.len()))
        .body(bytes.to_vec())
        .unwrap()
        .into()
}

#[test]
fn ranges_are_written_at_their_offsets_and_only_failed_parts_are_retried() {
    let (package, data) = fixture();
    let attempts = Arc::new(AtomicUsize::new(0));
    let tail = Arc::new(AtomicUsize::new(0));
    let mut received = 0;
    let mut verified = false;
    let (result, staged) = with_staging(|output| {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path(), &package).unwrap();
        let attempts = attempts.clone();
        let tail = tail.clone();
        let data = data.clone();
        download_source(
            &package,
            &cache,
            output,
            &|| false,
            &mut |event| match event {
                DownloadProgress::Downloading { received: next } => {
                    assert!(next > received && next <= package.size);
                    received = next;
                }
                DownloadProgress::Verifying => {
                    assert_eq!(received, package.size);
                    verified = true;
                }
                DownloadProgress::Starting { received } => assert_eq!(received, 0),
            },
            move |range, _| {
                let range = range.unwrap();
                if range.starts_with("bytes=0-") {
                    if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                        return Err("timeout".into());
                    }
                } else {
                    tail.fetch_add(1, Ordering::Relaxed);
                }
                Ok(partial(&data, range))
            },
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert!(verified);
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
    assert_eq!(tail.load(Ordering::Relaxed), 1);
    assert_eq!(staged, data);
}

#[test]
fn interrupted_response_resumes_at_the_first_unread_byte() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(PART_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(&socket);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhe").unwrap();
    });
    let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let package = Package {
        url: url.parse().unwrap(),
        size: 5,
        sha256: Sha256::digest(b"hello").into(),
    };
    let calls = AtomicUsize::new(0);
    let (result, bytes) = with_staging(|output| {
        let cache = Cache::open(root.path(), &package).unwrap();
        download_source(&package, &cache, output, &|| false, &mut |_| {}, move |range, timeout| {
            let range = range.unwrap();
            if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                assert_eq!(range, "bytes=0-4");
                Ok(client.get(&url).timeout(timeout).send().unwrap())
            } else {
                assert_eq!(range, "bytes=2-4");
                Ok(partial(b"hello", range))
            }
        })
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    server.join().unwrap();
    assert_eq!(bytes, b"hello");
}

#[test]
fn only_unsupported_ranges_use_one_full_request() {
    let (package, data) = fixture();
    for unsupported in [true, false] {
        let full = Arc::new(AtomicUsize::new(0));
        let attempts = Arc::new(AtomicUsize::new(0));
        let (result, staged) = with_staging(|output| {
            let root = tempfile::tempdir().unwrap();
            let cache = Cache::open(root.path(), &package).unwrap();
            let attempts = attempts.clone();
            let full = full.clone();
            let data = data.clone();
            download_source(&package, &cache, output, &|| false, &mut |_| {}, move |range, _| {
                if range.is_some() {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    if !unsupported {
                        return Err("timeout".into());
                    }
                    return Ok(http::Response::new("ignored range").into());
                }
                full.fetch_add(1, Ordering::Relaxed);
                Ok(http::Response::new(data.clone()).into())
            })
        });
        if !unsupported {
            assert!(result.is_err());
            assert_eq!(full.load(Ordering::Relaxed), 0);
            assert!(staged.is_empty());
            continue;
        }
        assert_eq!(result.unwrap(), DownloadOutcome::Verified);
        assert_eq!(full.load(Ordering::Relaxed), 1);
        let count = attempts.load(Ordering::Relaxed);
        assert!((1..=2 * ATTEMPTS).contains(&count));
        assert_eq!(count < ATTEMPTS, unsupported);
        assert_eq!(staged, data);
    }
}

#[test]
fn cancellation_stops_parallel_writes_and_never_starts_a_full_download() {
    let (package, data) = fixture();
    let cancelled = Cell::new(false);
    let mut first = 0;
    let (result, _) = with_staging(|output| {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::open(root.path(), &package).unwrap();
        let data = data.clone();
        download_source(
            &package,
            &cache,
            output,
            &|| cancelled.get(),
            &mut |event| {
                if matches!(event, DownloadProgress::Starting { .. }) {
                    return;
                }
                assert!(!cancelled.replace(true));
                let DownloadProgress::Downloading { received } = event else {
                    panic!()
                };
                first = received;
            },
            move |range, _| Ok(partial(&data, range.unwrap())),
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Cancelled);
    assert!(first > 0 && first <= package.size);
}

#[test]
fn corrupt_mixed_data_is_discarded_before_clean_single_source_recovery() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    let cache = Cache::open(root.path(), &package).unwrap();
    let sources = [Source::GitHub(package.url.clone()), Source::Orange(package.url.clone())];
    let bytes = data.clone();
    let (result, staged) = with_staging(|output| {
        download_package(
            &sources,
            &package,
            &cache,
            output,
            &|| false,
            &mut |_| {},
            move |source, range, _| {
                let Some(range) = range else {
                    return Ok(http::Response::new(bytes.clone()).into());
                };
                let mut data = bytes.clone();
                if matches!(source, Source::GitHub(_)) {
                    data[0] ^= 1;
                }
                Ok(partial(&data, range))
            },
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert_eq!(staged, data);
    assert!(!cache.part(0).exists());
}

#[test]
fn reopened_cache_skips_complete_parts_and_resumes_partial_parts() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    {
        let cache = Cache::open(root.path(), &package).unwrap();
        fs::write(cache.part(0), &data[..73]).unwrap();
        fs::write(cache.part(PART_SIZE), &data[PART_SIZE as usize..]).unwrap();
    }
    let cache = Cache::open(root.path(), &package).unwrap();
    let mut events = Vec::new();
    let (result, staged) = with_staging(|output| {
        let data = data.clone();
        download_source(
            &package,
            &cache,
            output,
            &|| false,
            &mut |event| events.push(event),
            move |range, _| {
                let expected = format!("bytes=73-{}", PART_SIZE - 1);
                assert_eq!(range, Some(expected.as_str()));
                Ok(partial(&data, range.unwrap()))
            },
        )
    });
    assert_eq!(events[0], DownloadProgress::Starting { received: 90 });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert_eq!(staged, data);
    drop(cache);
    let mut different = package;
    different.sha256[0] ^= 1;
    let fresh = Cache::open(root.path(), &different).unwrap();
    assert!(!fresh.part(0).exists());
}

#[test]
fn rate_limited_source_leaves_cached_bytes_for_the_next_source() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    let cache = Cache::open(root.path(), &package).unwrap();
    fs::write(cache.part(0), &data[..PART_SIZE as usize]).unwrap();
    let sources = [
        super::super::Source::GitHub(package.url.clone()),
        super::super::Source::Cloudflare(package.url.clone()),
    ];
    let mut events = Vec::new();
    let (result, staged) = with_staging(|output| {
        let bytes = data.clone();
        download_package(
            &sources,
            &package,
            &cache,
            output,
            &|| false,
            &mut |event| events.push(event),
            move |source, range, _| {
                let range = range.unwrap();
                assert!(range.starts_with(&format!("bytes={PART_SIZE}-")));
                if matches!(source, Source::GitHub(_)) {
                    return Ok(http::Response::builder()
                        .status(429)
                        .header(header::RETRY_AFTER, "60")
                        .body("")
                        .unwrap()
                        .into());
                }
                Ok(partial(&bytes, range))
            },
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert!(!events.contains(&DownloadProgress::Starting { received: 0 }));
    assert_eq!(staged, data);
}

#[test]
fn concurrency_recovers_gradually_and_stays_bounded() {
    let mut window = Window { limit: 4, successes: 0 };
    window.record(false);
    assert_eq!(window.limit, 2);
    window.record(true);
    assert_eq!(window.limit, 2);
    window.record(true);
    assert_eq!(window.limit, 3);
    for _ in 0..100 {
        window.record(true);
    }
    assert_eq!(window.limit, WORKERS);
    for _ in 0..10 {
        window.record(false);
    }
    assert_eq!(window.limit, 1);
}

#[test]
fn retry_after_delays_the_next_range_request() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    let cache = Cache::open(root.path(), &package).unwrap();
    fs::write(cache.part(0), &data[..PART_SIZE as usize]).unwrap();
    let bytes = data.clone();
    let limited = std::sync::OnceLock::new();
    let (result, staged) = with_staging(|output| {
        download_source(&package, &cache, output, &|| false, &mut |_| {}, move |range, _| {
            if limited.set(Instant::now()).is_ok() {
                return Ok(http::Response::builder()
                    .status(429)
                    .header(header::RETRY_AFTER, "1")
                    .body("")
                    .unwrap()
                    .into());
            }
            assert!(limited.get().unwrap().elapsed() >= Duration::from_secs(1));
            Ok(partial(&bytes, range.unwrap()))
        })
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert_eq!(staged, data);
}

#[test]
fn idle_source_finishes_a_stalled_tail_without_waiting_for_the_first_reader() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    let cache = Cache::open(root.path(), &package).unwrap();
    let sources = [Source::GitHub(package.url.clone()), Source::Orange(package.url.clone())];
    let (release, blocked) = mpsc::channel();
    let blocked = std::sync::Mutex::new(blocked);
    let (started, requests) = mpsc::channel();
    let bytes = data.clone();
    let mut received = 0;
    let (result, staged) = with_staging(|output| {
        download_package(
            &sources,
            &package,
            &cache,
            output,
            &|| false,
            &mut |event| {
                if let DownloadProgress::Downloading { received: next } = event {
                    assert!(next > received && next <= package.size);
                    received = next;
                }
            },
            move |source, range, _| {
                let range = range.unwrap();
                let slow = matches!(source, Source::GitHub(_));
                started.send((slow, range.to_owned())).unwrap();
                if slow {
                    let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(5));
                }
                Ok(partial(&bytes, range))
            },
        )
    });
    release.send(()).unwrap();
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert_eq!(staged, data);
    assert_eq!(received, package.size);
    let requests: Vec<_> = requests.try_iter().collect();
    let first = format!("bytes=0-{}", PART_SIZE - 1);
    assert!(requests.contains(&(true, first.clone())));
    assert!(requests.contains(&(false, first)));
    assert_eq!(requests.len(), 3);
}

#[test]
fn invalid_ranges_and_unsupported_sources_do_not_force_a_full_download() {
    let (package, data) = fixture();
    let root = tempfile::tempdir().unwrap();
    let cache = Cache::open(root.path(), &package).unwrap();
    let sources = [
        Source::GitHub(package.url.clone()),
        Source::Cloudflare(package.url.clone()),
        Source::Orange(package.url.clone()),
    ];
    let bytes = data.clone();
    let (result, staged) = with_staging(|output| {
        download_package(
            &sources,
            &package,
            &cache,
            output,
            &|| false,
            &mut |_| {},
            move |source, range, _| {
                let range = range.unwrap();
                match source {
                    Source::GitHub(_) => Ok(http::Response::new("ignored range").into()),
                    Source::Cloudflare(_) => Ok(partial(&bytes, "bytes=0-1")),
                    Source::Orange(_) => Ok(partial(&bytes, range)),
                }
            },
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Verified);
    assert_eq!(staged, data);
}
