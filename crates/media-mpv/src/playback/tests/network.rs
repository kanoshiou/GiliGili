use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    process,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use super::*;

pub(in crate::playback) static TEST_CA: std::sync::OnceLock<String> = std::sync::OnceLock::new();

const AGENT: &str = "GiliGili libmpv test";
const REFERER: &str = "https://www.bilibili.com/";
const CHILD: &str = "GILIGILI_MPV_LOOPBACK_CHILD";

fn isolated(env: &[(&str, &str)]) {
    let mut child = process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
        .env(CHILD, "1");
    for name in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "request_method",
        "ssl_cert_file",
        "ssl_cert_dir",
        "curl_ca_bundle",
    ] {
        child.env_remove(name).env_remove(name.to_ascii_uppercase());
    }
    child.envs(env.iter().copied());
    let output = child.output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn wave() -> Vec<u8> {
    let rate = 192000u32;
    let bytes = rate * 6 * 24;
    let mut data = b"RIFF".to_vec();
    data.extend((bytes + 36).to_le_bytes());
    data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    data.extend(rate.to_le_bytes());
    data.extend((rate * 6).to_le_bytes());
    data.extend(b"\x06\0\x18\0data");
    data.extend(bytes.to_le_bytes());
    data.resize(bytes as usize + 44, 0);
    data
}

fn respond(
    stream: TcpStream,
    tls: Option<&Arc<rustls::ServerConfig>>,
    data: &[u8],
    log: &Mutex<Vec<String>>,
) -> io::Result<()> {
    let timeout = Some(Duration::from_secs(10));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    if let Some(config) = tls {
        let session = rustls::ServerConnection::new(config.clone()).unwrap();
        transfer(rustls::StreamOwned::new(session, stream), data, log)
    } else {
        transfer(stream, data, log)
    }
}

fn transfer(mut stream: impl io::Read + Write, data: &[u8], log: &Mutex<Vec<String>>) -> io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        if reader.read_line(&mut request)? == 0 {
            return Ok(());
        }
    }

    log.lock().unwrap().push(request.clone());
    if data.is_empty() {
        return stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    }
    if request.starts_with("GET /start ") {
        return stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /audio.wav\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    }
    let offset = request
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("range: bytes=")?
                .split_once('-')?
                .0
                .parse::<usize>()
                .ok()
        })
        .unwrap_or(0);
    let len = data.len();
    if offset >= len {
        return write!(
            stream,
            "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nConnection: close\r\n\r\n"
        );
    }
    write!(
        stream,
        "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {offset}-{}/{len}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        len - 1,
        len - offset
    )?;
    stream.write_all(&data[offset..])
}

fn serve(
    data: Vec<u8>,
    tls: Option<Arc<rustls::ServerConfig>>,
    run: impl FnOnce(u16, &Mutex<Vec<String>>),
) -> Vec<String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Mutex::new(Vec::new());
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            for socket in listener.incoming() {
                let stream = socket.unwrap();
                if stop.load(Ordering::Acquire) {
                    break;
                }
                scope.spawn(|| {
                    if let Err(error) = respond(stream, tls.as_ref(), &data, &log) {
                        assert!(
                            matches!(
                                error.kind(),
                                io::ErrorKind::BrokenPipe
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionAborted
                            ),
                            "{error}"
                        );
                    }
                });
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(addr.port(), &log)));
        stop.store(true, Ordering::Release);
        drop(TcpStream::connect(addr).unwrap());
        if let Err(e) = result {
            std::panic::resume_unwind(e)
        }
    });
    log.into_inner().unwrap()
}

fn play(url: String, check: impl FnOnce(&dyn Player, &mut Updates)) {
    let backend = MpvBackend::default();
    let mut options = video_options(false);
    options.mode = Mode::Audio;
    options.target = None;
    let media = Media {
        candidates: vec![MediaCandidate { url, audio: None }],
        referer: REFERER.into(),
    };
    let (player, mut updates) = backend
        .start(Source::Online(media), String::new(), options, AGENT)
        .unwrap();
    check(&*player, &mut updates);
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
fn redirect_keeps_headers_and_five_second_rewind_hits_cache() {
    if std::env::var_os(CHILD).is_none() {
        return isolated(&[]);
    }
    check_rewind("http", None);
}

#[cfg(target_os = "macos")]
#[test]
fn http_proxy_exclusions_still_allow_loopback() {
    if std::env::var_os(CHILD).is_none() {
        let requests = serve(Vec::new(), None, |port, _| {
            let proxy = format!("http://127.0.0.1:{port}");
            isolated(&[("HTTP_PROXY", &proxy), ("NO_PROXY", "127.0.0.1")]);
        });
        assert!(requests.is_empty());
        return;
    }
    check_rewind("http", None);
}

#[test]
fn https_redirect_and_rewind_with_a_local_ca() {
    if std::env::var_os(CHILD).is_none() {
        return isolated(&[]);
    }
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let tls =
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![identity.cert.der().clone()], key.into())
            .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, identity.cert.pem()).unwrap();
    TEST_CA.set(ca.to_str().unwrap().to_owned()).unwrap();
    check_rewind("https", Some(Arc::new(tls)));
}

fn check_rewind(scheme: &str, tls: Option<Arc<rustls::ServerConfig>>) {
    assert_eq!(BACKWARD_CACHE_MIB, 8);
    let log = serve(wave(), tls, |port, log| {
        play(format!("{scheme}://127.0.0.1:{port}/start"), |player, updates| {
            next_matching(updates, |update| {
                update.status.as_ref().is_some_and(|s| {
                    s.phase == Phase::Playing
                        && s.stats.buffer_seconds.is_some_and(|seconds| s.position + seconds > 14.)
                })
            });
            player.send(Command::SetPaused(true));
            let count = log.lock().unwrap().len();
            for (revision, position) in [(1, 10.), (2, 5.)] {
                player.send(Command::SeekTo { position, revision });
                next_matching(updates, |update| {
                    update.status.as_ref().is_some_and(|s| {
                        s.phase == Phase::Paused
                            && s.seek_revision == revision
                            && s.confirmed_position
                                .is_some_and(|p| (p.as_secs_f64() - position).abs() < 0.35)
                    })
                });
                assert_eq!(log.lock().unwrap().len(), count);
            }
        });
    });

    for path in ["/start", "/audio.wav"] {
        let request = log.iter().find(|req| req.starts_with(&format!("GET {path} "))).unwrap();
        for header in [
            format!("Referer: {REFERER}"),
            format!("User-Agent: {AGENT}"),
            "Range: bytes=0-".into(),
        ] {
            assert!(
                request.lines().any(|line| line.eq_ignore_ascii_case(&header)),
                "missing {header} in {request}"
            );
        }
    }
}

#[test]
fn rejected_proxy_never_falls_back_to_origin() {
    if std::env::var_os(CHILD).is_none() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let outgoing = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let refused = format!("http://{}", outgoing.local_addr().unwrap());
        isolated(&[("HTTP_PROXY", &refused)]);
        for (key, method) in [
            ("HTTP_PROXY", "GET http://"),
            ("http_proxy", "GET http://"),
            #[cfg(target_os = "macos")]
            ("HTTPS_PROXY", "CONNECT "),
        ] {
            let requests = serve(Vec::new(), None, |port, _| {
                let proxy = format!("http://127.0.0.1:{port}");
                if cfg!(unix) && key == "http_proxy" {
                    isolated(&[("HTTP_PROXY", &refused), (key, &proxy)]);
                } else {
                    isolated(&[(key, &proxy)]);
                }
            });
            assert!(requests.iter().any(|req| req.starts_with(method)), "{key}: {requests:?}");
        }
        return;
    }
    let origin = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let scheme = if std::env::var_os("HTTPS_PROXY").is_some() {
        "https"
    } else {
        "http"
    };
    play(
        format!("{scheme}://{}/audio.wav", origin.local_addr().unwrap()),
        |_, updates| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let update = complete(updates.next(), deadline).expect("closed without a proxy error");
                if matches!(update.status.map(|s| s.phase), Some(Phase::Failed(_))) {
                    break;
                }
            }
        },
    );
    origin.set_nonblocking(true).unwrap();
    assert_eq!(origin.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
}
