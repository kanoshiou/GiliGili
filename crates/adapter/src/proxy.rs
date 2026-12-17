#[cfg(target_os = "linux")]
mod desktop_proxy;

use std::{borrow::Cow, time::Duration};
use app_core::network::ProxyMode;
use reqwest::{
    Proxy,
    blocking::{Client, ClientBuilder},
    redirect::Policy,
};
use url::Url;

pub(crate) fn client_builder(redirect: Policy, http2: bool) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder()
        .tls_backend_native()
        .user_agent(crate::bilibili::USER_AGENT)
        .https_only(true)
        .redirect(redirect)
        .referer(false)
        .retry(reqwest::retry::never());
    if http2 { builder } else { builder.http1_only() }
}

#[derive(Clone)]
pub(crate) struct ExternalClient {
    client: Client,
    #[cfg(target_os = "linux")]
    desktop: Option<(bool, Duration)>,
}

impl ExternalClient {
    pub(crate) fn new(mode: &ProxyMode, http2: bool, timeout: Duration) -> Result<Self, String> {
        let builder = client_builder(Policy::none(), http2);
        let builder = match mode {
            ProxyMode::System => match https_environment_proxy() {
                Some(proxy) => builder.proxy(proxy),
                None => {
                    #[cfg(target_os = "linux")]
                    return Ok(Self {
                        client: build(builder.no_proxy(), timeout)?,
                        desktop: Some((http2, timeout)),
                    });
                    #[cfg(not(target_os = "linux"))]
                    builder
                }
            },
            ProxyMode::Direct => builder.no_proxy(),
            ProxyMode::Manual(url) => {
                builder.proxy(Proxy::all(url.as_url().clone()).map_err(|_| "无法设置代理。".to_owned())?)
            }
        };
        Ok(Self {
            client: build(builder, timeout)?,
            #[cfg(target_os = "linux")]
            desktop: None,
        })
    }

    pub(crate) fn for_url(&self, _url: &Url) -> Result<Cow<'_, Client>, String> {
        #[cfg(target_os = "linux")]
        if let Some((http2, timeout)) = self.desktop
            && let Some(proxy) = desktop_proxy::lookup(_url)?
        {
            return build(client_builder(Policy::none(), http2).proxy(proxy), timeout).map(Cow::Owned);
        }
        Ok(Cow::Borrowed(&self.client))
    }
}

fn build(builder: reqwest::ClientBuilder, timeout: Duration) -> Result<Client, String> {
    ClientBuilder::from(builder)
        .timeout(timeout)
        .build()
        .map_err(|_| "无法初始化网络客户端。".to_owned())
}

fn https_environment_proxy() -> Option<Proxy> {
    if std::env::var_os("REQUEST_METHOD").is_some() {
        return None;
    }
    [("HTTPS_PROXY", "https_proxy"), ("ALL_PROXY", "all_proxy")]
        .into_iter()
        .filter_map(|(upper, lower)| std::env::var(upper).or_else(|_| std::env::var(lower)).ok())
        .find_map(|value| https_proxy(&value))
}

fn https_proxy(value: &str) -> Option<Proxy> {
    let uri: http::Uri = value.parse().ok()?;
    uri.authority()?;
    match uri.scheme_str() {
        None | Some("http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h") => {
            Proxy::https(value)
                .ok()
                .map(|proxy| proxy.no_proxy(reqwest::NoProxy::from_env()))
        }
        _ => None,
    }
}
