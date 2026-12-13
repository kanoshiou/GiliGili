use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use app_core::cache::Key;
pub(super) use app_core::cache::Kind;
use reqwest::{blocking::Response, header};
use sha2::{Digest, Sha256};
use url::Url;

pub(super) fn key(kind: Kind, url: &Url, referer: &str) -> Key {
    let mut digest = Sha256::new();
    digest.update(url.as_str());
    digest.update([0]);
    digest.update(referer.as_bytes());
    Key::new(kind, digest.finalize().into())
}

pub(super) fn expiry(response: &Response, url: &Url, kind: Kind) -> Option<SystemTime> {
    let headers = response.headers();
    if response.url() != url
        || response.status() != reqwest::StatusCode::OK
        || headers.contains_key(header::SET_COOKIE)
        || headers.contains_key(header::WWW_AUTHENTICATE)
    {
        return None;
    }
    header_expiry(headers, kind, SystemTime::now())
}

fn header_expiry(headers: &header::HeaderMap, kind: Kind, now: SystemTime) -> Option<SystemTime> {
    if headers.get_all(header::PRAGMA).iter().any(|value| {
        value.to_str().map_or(true, |value| {
            value
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case("no-cache"))
        })
    }) {
        return None;
    }
    for value in headers.get_all(header::VARY) {
        for name in value.to_str().ok()?.split(',') {
            match name.trim().to_ascii_lowercase().as_str() {
                "accept" | "accept-encoding" | "referer" | "user-agent" => {}
                "origin" | "x1-bilispy-color" if kind == Kind::Image => {}
                _ => return None,
            }
        }
    }
    let mut freshness = match kind {
        Kind::Image => Duration::from_secs(14 * 24 * 3600),
        Kind::Network => Duration::from_secs(15),
    };
    let mut max_age = None::<Duration>;
    for value in headers.get_all(header::CACHE_CONTROL) {
        for directive in value.to_str().ok()?.split(',') {
            let (name, value) = directive.trim().split_once('=').unwrap_or((directive.trim(), ""));
            match name.trim().to_ascii_lowercase().as_str() {
                "no-store" | "no-cache" | "private" => return None,
                "max-age" | "s-maxage" => {
                    let value = Duration::from_secs(value.trim().trim_matches('"').parse().ok()?);
                    max_age = Some(max_age.map_or(value, |previous| previous.min(value)));
                }
                _ => {}
            }
        }
    }
    let age = Duration::from_secs(
        headers
            .get(header::AGE)
            .map_or(Some(0), |age| age.to_str().ok()?.parse().ok())?,
    );
    if let Some(max_age) = max_age {
        freshness = freshness.min(max_age.saturating_sub(age));
    } else if let Some(expires) = headers.get(header::EXPIRES) {
        let expires = httpdate::parse_http_date(expires.to_str().ok()?).ok()?;
        freshness = freshness.min(expires.duration_since(now).ok()?);
    } else {
        freshness = freshness.saturating_sub(age);
    }
    (!freshness.is_zero()).then(|| now + freshness)
}

type AssetResult = Result<Arc<[u8]>, app_core::RequestError>;
type AssetRead = Arc<OnceLock<(u64, AssetResult)>>;

#[derive(Default)]
pub(super) struct AssetReads {
    running: Mutex<BTreeMap<(u64, Key), AssetRead>>,
}

impl AssetReads {
    pub(super) fn get(
        &self,
        generation: u64,
        key: Key,
        limit: u64,
        fetch: impl Fn() -> AssetResult,
    ) -> AssetResult {
        let id = (generation, key);
        let lock = || self.running.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            let read = lock().entry(id).or_default().clone();
            let (started_limit, result) = read.get_or_init(|| (limit, fetch()));
            let mut running = lock();
            if running.get(&id).is_some_and(|current| Arc::ptr_eq(current, &read)) {
                running.remove(&id);
            }
            drop(running);
            match result {
                Ok(bytes) if bytes.len() as u64 > limit => {
                    return Err(super::http_error(super::HttpError::InvalidResponse));
                }
                Err(app_core::RequestError::InvalidResponse(_)) if *started_limit < limit => continue,
                _ => return result.clone(),
            }
        }
    }
}

type CredentialDigest = Option<[u8; 32]>;
type Read<T, E> = Arc<OnceLock<Result<Cached<T>, E>>>;

pub(super) struct CookieReads<T, E> {
    entries: Mutex<BTreeMap<CredentialDigest, Read<T, E>>>,
    ttl: Duration,
}

struct Cached<T> {
    value: T,
    expires: Instant,
}

impl<T: Clone, E: Clone> CookieReads<T, E> {
    const MAX_SCOPES: usize = 16;

    pub(super) fn new(ttl: Duration) -> Self {
        Self { entries: Mutex::default(), ttl }
    }

    fn lock_entries(&self) -> MutexGuard<'_, BTreeMap<CredentialDigest, Read<T, E>>> {
        self.entries.lock().unwrap_or_else(|error| {
            let mut entries = error.into_inner();
            entries.clear();
            self.entries.clear_poison();
            entries
        })
    }

    pub(super) fn clear(&self) {
        self.lock_entries().clear();
    }

    pub(super) fn get(
        &self,
        cookie: Option<&header::HeaderValue>,
        clock: impl Fn() -> Instant,
        load: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let scope = cookie.map(|cookie| Sha256::digest(cookie.as_bytes()).into());
        let entry = {
            let mut entries = self.lock_entries();
            let now = clock();
            entries.retain(|_, entry| match entry.get() {
                Some(Ok(cached)) => now < cached.expires,
                Some(Err(_)) => false,
                None => true,
            });
            let entry = entries.entry(scope).or_default();
            if let Some(Ok(cached)) = entry.get() {
                return Ok(cached.value.clone());
            }
            Arc::clone(entry)
        };
        let result =
            entry.get_or_init(|| load().map(|value| Cached { value, expires: clock() + self.ttl }));
        let mut entries = self.lock_entries();
        entries.retain(|_, entry| !matches!(entry.get(), Some(Err(_))));
        if entries.len() > Self::MAX_SCOPES {
            let mut cached: Vec<_> = entries
                .iter()
                .filter_map(|(&scope, entry)| Some((entry.get()?.as_ref().ok()?.expires, scope)))
                .collect();
            cached.sort_unstable();
            let excess = cached.len().saturating_sub(Self::MAX_SCOPES);
            for (_, scope) in cached.into_iter().take(excess) {
                entries.remove(&scope);
            }
        }
        result.as_ref().map(|cached| cached.value.clone()).map_err(Clone::clone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_reads_share_one_buffer_and_do_not_retain_responses() {
        let reads = AssetReads::default();
        let key = Key::new(Kind::Image, [1; 32]);
        std::thread::scope(|scope| {
            let (started, wait) = std::sync::mpsc::channel();
            let reads = &reads;
            let first = scope.spawn(move || {
                reads
                    .get(1, key, 4, || {
                        started.send(()).unwrap();
                        let end = Instant::now() + Duration::from_secs(5);
                        while !reads
                            .running
                            .lock()
                            .unwrap()
                            .values()
                            .any(|entry| Arc::strong_count(entry) == 3)
                        {
                            assert!(Instant::now() < end);
                            std::thread::yield_now();
                        }
                        Ok(Arc::from([1]))
                    })
                    .unwrap()
            });
            wait.recv().unwrap();
            let second = reads.get(1, key, 8, || unreachable!()).unwrap();
            assert!(Arc::ptr_eq(&second, &first.join().unwrap()));
        });
        assert!(reads.running.lock().unwrap().is_empty());
        assert_eq!(&*reads.get(1, key, 4, || Ok(Arc::from([2]))).unwrap(), &[2]);
    }

    #[test]
    fn shared_responses_still_enforce_the_callers_download_limit() {
        let reads = AssetReads::default();
        let key = Key::new(Kind::Image, [1; 32]);
        let insert = |limit, result| {
            reads
                .running
                .lock()
                .unwrap()
                .insert((1, key), Arc::new(OnceLock::from((limit, result))));
        };
        insert(8, Ok(Arc::from([1, 2, 3, 4, 5])));
        assert!(reads.get(1, key, 4, || unreachable!()).is_err());
        insert(4, Err(app_core::RequestError::InvalidResponse(String::new())));
        assert_eq!(&*reads.get(1, key, 8, || Ok(Arc::from([2]))).unwrap(), &[2]);
    }

    #[test]
    fn changed_generation_never_joins_an_earlier_fetch() {
        let reads = AssetReads::default();
        let key = Key::new(Kind::Image, [1; 32]);
        let result = reads.get(1, key, 4, || {
            assert_eq!(&*reads.get(2, key, 4, || Ok(Arc::from([2])))?, &[2]);
            Err(app_core::RequestError::Retryable(String::new()))
        });
        assert!(result.is_err());
        assert!(reads.running.lock().unwrap().is_empty());
    }

    #[test]
    fn image_freshness_is_capped_and_respects_shorter_http_lifetimes() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let mut headers = header::HeaderMap::new();
        let expected = Some(now + Duration::from_secs(14 * 24 * 3600));
        assert_eq!(header_expiry(&headers, Kind::Image, now), expected);
        assert_eq!(
            header_expiry(&headers, Kind::Network, now),
            Some(now + Duration::from_secs(15))
        );
        headers.insert(header::CACHE_CONTROL, "max-age=2592000".parse().unwrap());
        assert_eq!(header_expiry(&headers, Kind::Image, now), expected);
        headers.insert(header::CACHE_CONTROL, "max-age=120".parse().unwrap());
        headers.insert(header::AGE, "20".parse().unwrap());
        assert_eq!(
            header_expiry(&headers, Kind::Image, now),
            Some(now + Duration::from_secs(100))
        );
        headers.insert(header::AGE, "120".parse().unwrap());
        assert_eq!(header_expiry(&headers, Kind::Image, now), None);
    }

    #[test]
    fn only_public_image_requests_have_fixed_absent_cdn_variant_headers() {
        let now = SystemTime::now();
        let mut headers = header::HeaderMap::new();
        headers.insert(header::VARY, "Accept-Encoding,Origin,X1-Bilispy-Color".parse().unwrap());
        headers.insert(header::CACHE_CONTROL, "max-age=31536000".parse().unwrap());
        assert_eq!(
            header_expiry(&headers, Kind::Image, now),
            Some(now + Duration::from_secs(14 * 24 * 3600))
        );
        assert_eq!(header_expiry(&headers, Kind::Network, now), None);
        for name in ["Cookie", "Authorization", "X-Unknown", "*"] {
            let mut varied = headers.clone();
            varied.append(header::VARY, name.parse().unwrap());
            assert_eq!(header_expiry(&varied, Kind::Image, now), None);
        }
    }

    #[test]
    fn image_freshness_does_not_override_private_or_variant_responses() {
        let now = SystemTime::now();
        for (name, value) in [
            (header::CACHE_CONTROL, "public, max-age=3600, no-store"),
            (header::CACHE_CONTROL, "max-age=3600, private"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::PRAGMA, "other, no-cache"),
            (header::VARY, "Accept-Encoding, Cookie"),
            (header::VARY, "*"),
        ] {
            let mut headers = header::HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            assert_eq!(header_expiry(&headers, Kind::Image, now), None);
        }
    }

    #[test]
    fn poisoned_read_cache_discards_cached_results_and_can_be_refilled() {
        let cache = CookieReads::<_, ()>::new(Duration::from_secs(60));
        assert_eq!(cache.get(None, Instant::now, || Ok(1)), Ok(1));

        let panicked = std::panic::catch_unwind(|| {
            let _ = cache.get(None, || std::panic::resume_unwind(Box::new(())), || Ok(2));
        });

        assert!(panicked.is_err());
        assert!(cache.entries.is_poisoned());
        assert_eq!(cache.get(None, Instant::now, || Ok(2)), Ok(2));
        assert!(!cache.entries.is_poisoned());
        assert_eq!(cache.get(None, Instant::now, || Ok(3)), Ok(2));
    }

    #[test]
    fn a_read_started_before_invalidation_does_not_replace_new_data() {
        let cache = CookieReads::<_, ()>::new(Duration::from_secs(60));
        let original = cache
            .get(None, Instant::now, || {
                cache.clear();
                assert_eq!(cache.get(None, Instant::now, || Ok(2)), Ok(2));
                Ok(1)
            })
            .unwrap();
        assert_eq!(original, 1);
        assert_eq!(cache.get(None, Instant::now, || unreachable!()), Ok(2));
    }
}
