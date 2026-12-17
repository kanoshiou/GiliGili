use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fmt,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkFailure {
    Offline,
    Timeout,
    Unreachable,
}

impl NetworkFailure {
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Offline => "网络不可达，请检查网络连接。",
            Self::Timeout => "网络较慢，请求超时。",
            Self::Unreachable => "无法连接服务器，请检查网络或代理设置。",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Background,
    Cover,
    #[default]
    Interactive,
    Playback,
}

impl Priority {
    pub fn concurrency(self) -> usize {
        match self {
            Self::Playback => 12,
            Self::Interactive => 10,
            Self::Cover => 6,
            Self::Background => 3,
        }
    }

    pub fn page(background: bool) -> Self {
        if background {
            Self::Background
        } else {
            Self::Interactive
        }
    }
}

#[derive(Clone, Default)]
pub struct ReadContext {
    pub priority: Priority,
    cancelled: Option<Arc<AtomicBool>>,
}

thread_local! {
    static CURRENT: RefCell<ReadContext> = RefCell::default();
}

impl ReadContext {
    pub fn current() -> Self {
        CURRENT.with_borrow(Clone::clone)
    }

    pub fn for_asset() -> Self {
        let mut context = Self::current();
        if context.cancelled.is_none() {
            context.priority = context.priority.min(Priority::Cover);
        }
        context
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub fn run<T>(&self, read: impl FnOnce() -> T) -> T {
        struct Restore(ReadContext);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(std::mem::take(&mut self.0));
            }
        }
        let _restore = Restore(CURRENT.replace(self.clone()));
        read()
    }

    pub fn background<T>(read: impl FnOnce() -> T) -> T {
        Self { priority: Priority::Background, cancelled: None }.run(read)
    }

    pub fn shared<T>(read: impl FnOnce() -> T) -> T {
        Self {
            priority: Self::current().priority,
            cancelled: None,
        }
        .run(read)
    }
}

#[derive(Default)]
pub struct ReadScope(Arc<AtomicBool>);

impl ReadScope {
    pub fn context(&self, priority: Priority) -> ReadContext {
        ReadContext { priority, cancelled: Some(self.0.clone()) }
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Drop for ReadScope {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct NetworkPrefs {
    pub proxy: ProxyMode,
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
            proxy: ProxyMode::System,
            http2: true,
            retry_count: 2,
            retry_delay_ms: 500,
            cache_max_bytes: Self::DEFAULT_CACHE_BYTES,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "Option<String>", into = "Option<String>")]
pub enum ProxyMode {
    #[default]
    System,
    Direct,
    Manual(ProxyUrl),
}

impl TryFrom<Option<String>> for ProxyMode {
    type Error = &'static str;

    fn try_from(value: Option<String>) -> Result<Self, Self::Error> {
        match value.as_deref() {
            None => Ok(Self::System),
            Some("direct") => Ok(Self::Direct),
            Some(endpoint) => endpoint.parse().map(Self::Manual),
        }
    }
}

impl From<ProxyMode> for Option<String> {
    fn from(mode: ProxyMode) -> Self {
        match mode {
            ProxyMode::System => None,
            ProxyMode::Direct => Some("direct".into()),
            ProxyMode::Manual(url) => Some(url.to_string()),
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
        const ERROR: &str = "请输入有效的 HTTP 或 SOCKS5 代理地址和端口。";
        let input = input.trim();
        let (scheme, address) = input.split_once("://").unwrap_or(("http", input));
        if !matches!(scheme, "http" | "socks5" | "socks5h") {
            return Err(ERROR);
        }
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
        let url = Url::parse(&format!("{scheme}://{authority}")).map_err(|_| ERROR)?;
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
            ("socks5://localhost:1080", "socks5://localhost:1080"),
            ("socks5h://[::1]:1080", "socks5h://[::1]:1080"),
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
    fn proxy_modes_preserve_existing_settings() {
        for (json, mode) in [
            ("{}", ProxyMode::System),
            (r#"{"proxy":null}"#, ProxyMode::System),
            (r#"{"proxy":"direct"}"#, ProxyMode::Direct),
            (
                r#"{"proxy":"http://127.0.0.1:7890"}"#,
                ProxyMode::Manual("127.0.0.1:7890".parse().unwrap()),
            ),
        ] {
            let prefs: NetworkPrefs = serde_json::from_str(json).unwrap();
            assert_eq!(prefs.proxy, mode);
            let saved = serde_json::to_string(&prefs).unwrap();
            assert_eq!(serde_json::from_str::<NetworkPrefs>(&saved).unwrap().proxy, mode);
        }
        for invalid in ["socks5://host", "socks4://host:80", "http://user@host:80", "host:0"] {
            assert!(invalid.parse::<ProxyUrl>().is_err());
        }
    }
}
