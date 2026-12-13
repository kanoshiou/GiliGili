use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct NetworkPrefs {
    pub proxy: Option<ProxyUrl>,
    pub http2: bool,
    pub retry_count: u8,
    pub retry_delay_ms: u64,
    pub cache_max_bytes: u64,
}

impl NetworkPrefs {
    pub const MAX_RETRY_COUNT: u8 = 8;
    pub const MAX_RETRY_DELAY_MS: u64 = 1_000;
    pub const DEFAULT_CACHE_BYTES: u64 = 256 * 1024 * 1024;
    pub const MAX_CACHE_BYTES: u64 = 1024 * 1024 * 1024;
}

impl Default for NetworkPrefs {
    fn default() -> Self {
        Self {
            proxy: None,
            http2: true,
            retry_count: 2,
            retry_delay_ms: 500,
            cache_max_bytes: Self::DEFAULT_CACHE_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProxyUrl(Url);

impl TryFrom<String> for ProxyUrl {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<ProxyUrl> for String {
    fn from(proxy: ProxyUrl) -> Self {
        proxy.to_string()
    }
}

impl FromStr for ProxyUrl {
    type Err = &'static str;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        const ERROR: &str = "请输入 HTTP 代理地址及端口，例如 http://127.0.0.1:7890。";
        let input = input.trim();
        let address = input.strip_prefix("http://").unwrap_or(input);
        let authority = address.strip_suffix('/').unwrap_or(address);
        let (host, port) = authority.rsplit_once(':').ok_or(ERROR)?;
        if host.is_empty()
            || host.contains(['/', '\\', '?', '#', '@', '%'])
            || host.chars().any(char::is_whitespace)
            || port.parse::<std::num::NonZeroU16>().is_err()
        {
            return Err(ERROR);
        }
        if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
            return Err(ERROR);
        }
        let url = Url::parse(&format!("http://{authority}")).map_err(|_| ERROR)?;
        if url.host().is_none() {
            return Err(ERROR);
        }
        Ok(Self(url))
    }
}

impl fmt::Display for ProxyUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let authority = &self.0[..url::Position::AfterPort];
        if self.0.port().is_some() {
            f.write_str(authority)
        } else {
            write!(f, "{authority}:80")
        }
    }
}

impl ProxyUrl {
    pub fn as_url(&self) -> &Url {
        &self.0
    }
}

pub struct ProxyEnvironment {
    endpoint: Url,
    bypass: String,
}

impl ProxyEnvironment {
    pub fn resolve(mut read: impl FnMut(&str) -> Option<String>) -> Option<Self> {
        let endpoint = [
            "ALL_PROXY",
            "all_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ]
        .into_iter()
        .filter_map(&mut read)
        .find_map(|value| {
            let uri = value.parse::<http::Uri>().ok()?;
            uri.authority()?;
            Some(match uri.scheme_str() {
                Some("http" | "https") => Url::parse(&value).ok(),
                None => Url::parse(&format!("http://{value}")).ok(),
                Some("socks" | "socks4" | "socks4a" | "socks5" | "socks5h") => None,
                _ => return None,
            })
        })??;
        let bypass = read("NO_PROXY")
            .or_else(|| read("no_proxy"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        Some(Self { endpoint, bypass })
    }

    pub fn for_target(&self, target: &Url) -> Option<Url> {
        let host = target.host_str()?.to_ascii_lowercase();
        (!self.bypass.split(',').any(|pattern| match pattern {
            "*" => true,
            s if s.starts_with('*') => host.ends_with(&s[1..]),
            s if s.starts_with('.') => host.ends_with(s),
            s if s.ends_with('*') => host.starts_with(&s[..s.len() - 1]),
            s if s.ends_with('.') => host.starts_with(s),
            s => host == s,
        }))
        .then(|| self.endpoint.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http2_defaults_to_enabled_unless_explicitly_disabled() -> serde_json::Result<()> {
        assert!(NetworkPrefs::default().http2);
        assert!(serde_json::from_str::<NetworkPrefs>("{}")?.http2);
        assert!(!serde_json::from_str::<NetworkPrefs>(r#"{"http2":false}"#)?.http2);
        Ok(())
    }

    #[test]
    fn proxy_display_preserves_explicit_ports_and_ipv6_brackets() -> Result<(), &'static str> {
        for (input, expected) in [
            ("PROXY.example:80", "http://proxy.example:80"),
            ("http://[2001:db8::1]:80/", "http://[2001:db8::1]:80"),
            ("http://[2001:db8::1]:3128/", "http://[2001:db8::1]:3128"),
        ] {
            let proxy: ProxyUrl = input.parse()?;
            assert_eq!(proxy.to_string(), expected);
        }
        Ok(())
    }

    #[test]
    fn environment_proxy_uses_first_valid_value_and_honors_host_patterns() {
        let proxy = ProxyEnvironment::resolve(|name| {
            match name {
                "ALL_PROXY" => Some("not a proxy address"),
                "HTTPS_PROXY" => Some("https://proxy.example:8080"),
                "HTTP_PROXY" => Some("fallback.example:8081"),
                "NO_PROXY" => Some("localhost,.LOCAL,internal*"),
                _ => None,
            }
            .map(str::to_owned)
        })
        .unwrap();
        for host in ["localhost", "media.local", "internal.example"] {
            let target = Url::parse(&format!("https://{host}/video")).unwrap();
            assert_eq!(proxy.for_target(&target), None);
        }
        let target = Url::parse("https://cdn.example/video").unwrap();
        assert_eq!(proxy.for_target(&target).unwrap().as_str(), "https://proxy.example:8080/");
    }
}
