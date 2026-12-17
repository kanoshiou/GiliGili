use std::{
    cell::Cell,
    io::{BufRead, BufReader},
    net::TcpListener,
    sync::atomic::AtomicUsize,
};

use super::*;
use super::super::{download_source, tests::with_staging};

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
    let attempts = AtomicUsize::new(0);
    let tail = AtomicUsize::new(0);
    let mut received = 0;
    let mut verified = false;
    let (result, staged) = with_staging(|output| {
        download_source(
            &package,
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
                DownloadProgress::Restarting => panic!(),
            },
            |range, _| {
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
    assert_eq!(attempts.into_inner(), 2);
    assert_eq!(tail.into_inner(), 1);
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
    let (tx, rx) = mpsc::sync_channel(5);
    let calls = Cell::new(0);
    assert!(fetch_part(
        0..5,
        5,
        &|range, timeout| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                assert_eq!(range, "bytes=0-4");
                Ok(client.get(&url).timeout(timeout).send().unwrap())
            } else {
                assert_eq!(range, "bytes=2-4");
                Ok(partial(b"hello", range))
            }
        },
        &AtomicBool::new(false),
        &tx
    ));
    server.join().unwrap();
    let mut bytes = Vec::new();
    for chunk in rx.try_iter() {
        assert_eq!(chunk.offset, bytes.len() as u64);
        bytes.extend(chunk.bytes);
    }
    assert_eq!(bytes, b"hello");
}

#[test]
fn unsupported_or_exhausted_ranges_use_one_full_request() {
    let (package, data) = fixture();
    for unsupported in [true, false] {
        let full = AtomicUsize::new(0);
        let attempts = AtomicUsize::new(0);
        let (result, staged) = with_staging(|output| {
            download_source(&package, output, &|| false, &mut |_| {}, |range, _| {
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
        assert_eq!(result.unwrap(), DownloadOutcome::Verified);
        assert_eq!(full.into_inner(), 1);
        let count = attempts.into_inner();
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
        download_source(
            &package,
            output,
            &|| cancelled.get(),
            &mut |event| {
                assert!(!cancelled.replace(true));
                let DownloadProgress::Downloading { received } = event else {
                    panic!()
                };
                first = received;
            },
            |range, _| Ok(partial(&data, range.unwrap())),
        )
    });
    assert_eq!(result.unwrap(), DownloadOutcome::Cancelled);
    assert!(first > 0 && first < package.size);
}

#[test]
fn valid_ranges_with_corrupt_data_fail_final_verification() {
    let (package, mut data) = fixture();
    data[0] ^= 1;
    let (result, _) = with_staging(|output| {
        download_source(&package, output, &|| false, &mut |_| {}, |range, _| {
            Ok(partial(&data, range.unwrap()))
        })
    });
    assert!(matches!(result,Err(DownloadError::Source(message)) if message.contains("SHA-256")));
}
