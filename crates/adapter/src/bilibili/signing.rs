use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use md5::{Digest, Md5};
use reqwest::header::{self, HeaderValue};
use serde::Deserialize;
use url::{Url, form_urlencoded};

use super::{API, Api, Envelope, RequestError, SITE, api_error, http_error};
use crate::bilibili::network::{HttpError, ResponseRead};

const INVALID_SYSTEM_TIME: &str = "系统时间无效，无法签名请求。";
pub(super) const WBI_KEY_TTL: Duration = Duration::from_secs(600);

impl Api {
    pub(super) fn sign_wbi_query(
        &self,
        params: impl IntoIterator<Item = (&'static str, String)>,
        cookie: Option<&HeaderValue>,
    ) -> Result<BTreeMap<&'static str, String>, WbiError> {
        let keys = self
            .wbi_keys
            .get(cookie, Instant::now, || self.fetch_wbi_keys(cookie))?;
        Ok(signed_query(params, &keys, unix_time().map_err(|_| WbiError::Clock)?))
    }

    fn fetch_wbi_keys(&self, cookie: Option<&HeaderValue>) -> Result<[u8; 64], WbiError> {
        let mut nav = self
            .transport
            .get(format!("{API}/x/web-interface/nav"))
            .no_redirect()
            .header(header::REFERER, SITE)
            .header(header::ACCEPT, "application/json");
        if let Some(cookie) = cookie {
            nav = nav.header(header::COOKIE, cookie);
        }
        let mut reply = nav.call().map_err(WbiError::Http)?;
        let response: Envelope<Nav> = reply.read_json().map_err(WbiError::Http)?;
        self.transport.observe_api_code(reply.url(), response.code);
        if !matches!(response.code, 0 | -101) {
            return Err(WbiError::Rejected(response.code, response.message));
        }
        let images = response
            .data
            .and_then(|data| data.wbi_img)
            .ok_or(WbiError::MissingKeys)?;
        let mut keys = [0; 64];
        for (bytes, image) in keys
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .zip([images.img_url, images.sub_url])
        {
            let url = Url::parse(&image).map_err(|_| WbiError::MissingKeys)?;
            let key = url
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .and_then(|name| name.strip_suffix(".png"))
                .filter(|key| key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .ok_or(WbiError::MissingKeys)?;
            bytes.copy_from_slice(key.as_bytes());
        }
        Ok(keys)
    }
}

#[derive(Clone, Debug)]
pub(super) enum WbiError {
    Http(HttpError),
    Rejected(i32, Option<String>),
    MissingKeys,
    Clock,
}

impl WbiError {
    pub(super) fn diagnostic(&self) -> String {
        match self {
            Self::Http(error) => error.diagnostic(),
            Self::Rejected(code, _) => format!("API code {code}"),
            Self::MissingKeys => "missing or invalid signing keys".into(),
            Self::Clock => "invalid system time".into(),
        }
    }
}

impl From<WbiError> for RequestError {
    fn from(error: WbiError) -> Self {
        match error {
            WbiError::Http(error) => http_error(error),
            WbiError::Rejected(code, message) => api_error(code, message),
            WbiError::MissingKeys => Self::InvalidResponse("哔哩哔哩未返回请求签名所需的数据。".into()),
            WbiError::Clock => Self::Retryable(INVALID_SYSTEM_TIME.into()),
        }
    }
}

#[derive(Deserialize)]
struct Nav {
    wbi_img: Option<Images>,
}

#[derive(Deserialize)]
struct Images {
    img_url: String,
    sub_url: String,
}

fn signed_query(
    params: impl IntoIterator<Item = (&'static str, String)>,
    keys: &[u8; 64],
    now: u64,
) -> BTreeMap<&'static str, String> {
    const ORDER: [usize; 32] = [
        46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
        28, 14, 39, 12, 38, 41, 13,
    ];
    let mut params: BTreeMap<_, _> = params.into_iter().collect();
    params.insert("wts", now.to_string());
    let mut encoder = form_urlencoded::Serializer::new(String::new());
    for (name, value) in &params {
        let filtered = value.replace(['!', '\'', '(', ')', '*'], "");
        encoder.append_pair(name, &filtered);
    }
    let query = encoder.finish().replace('+', "%20").replace("%7E", "~");
    let mix = ORDER.map(|index| keys[index]);
    let mut digest = Md5::new_with_prefix(query);
    digest.update(mix);
    params.insert("w_rid", format!("{:x}", digest.finalize()));
    params
}

pub(super) fn sign_app_query<'a, S: Into<String>>(
    params: impl IntoIterator<Item = (&'a str, S)>,
) -> Result<BTreeMap<&'a str, String>, RequestError> {
    const KEY: &str = "dfca71928277209b";
    const SECRET: &str = "b5475a8825547a4fc26c7d518eaaa02e";
    let mut params: BTreeMap<_, _> =
        params.into_iter().map(|(key, value)| (key, value.into())).collect();
    params.remove("sign");
    params.insert("appkey", KEY.into());
    params.insert("ts", unix_time()?.to_string());
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&params)
        .finish()
        .replace('+', "%20")
        .replace("%21", "!")
        .replace("%27", "'")
        .replace("%28", "(")
        .replace("%29", ")")
        .replace("%7E", "~");
    params.insert("sign", format!("{:x}", Md5::digest(query + SECRET)));
    Ok(params)
}

fn unix_time() -> Result<u64, RequestError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| RequestError::Retryable(INVALID_SYSTEM_TIME.into()))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use crate::bilibili::cache::CookieReads;

    use super::*;

    #[test]
    fn wbi_keys_are_reused_within_each_credential_scope() {
        let cache = CookieReads::<[u8; 64], WbiError>::new(WBI_KEY_TTL);
        let now = Instant::now();
        let account = HeaderValue::from_static("SESSDATA=account");
        let other = HeaderValue::from_static("SESSDATA=other");
        for (cookie, key) in [(None, [1; 64]), (Some(&account), [2; 64]), (Some(&other), [3; 64])] {
            assert_eq!(cache.get(cookie, || now, || Ok(key)).unwrap(), key);
        }
        for (cookie, key) in [(None, [1; 64]), (Some(&account), [2; 64]), (Some(&other), [3; 64])] {
            assert_eq!(cache.get(cookie, || now, || panic!("unexpected key fetch")).unwrap(), key);
        }
    }

    #[test]
    fn wbi_keys_expire_after_a_completed_fetch() {
        let cache = CookieReads::<[u8; 64], WbiError>::new(WBI_KEY_TTL);
        let now = Instant::now();
        let clock = Cell::new(now);
        let loaded = now + Duration::from_secs(1);
        cache
            .get(
                None,
                || clock.get(),
                || {
                    clock.set(loaded);
                    Ok([1; 64])
                },
            )
            .unwrap();
        clock.set(now + WBI_KEY_TTL);
        assert_eq!(
            cache
                .get(None, || clock.get(), || panic!("unexpected key fetch"))
                .unwrap(),
            [1; 64]
        );
        clock.set(loaded + WBI_KEY_TTL);
        assert_eq!(cache.get(None, || clock.get(), || Ok([2; 64])).unwrap(), [2; 64]);
    }

    #[test]
    fn failed_wbi_key_loads_are_discarded() {
        let cache = CookieReads::<[u8; 64], WbiError>::new(WBI_KEY_TTL);
        let now = Instant::now();
        assert!(matches!(
            cache.get(None, || now, || Err(WbiError::MissingKeys)),
            Err(WbiError::MissingKeys)
        ));
        assert_eq!(cache.get(None, || now, || Ok([1; 64])).unwrap(), [1; 64]);
    }
}
