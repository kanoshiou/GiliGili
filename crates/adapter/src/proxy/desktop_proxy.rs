use std::{
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

use gio::{
    Cancellable, ProxyResolver,
    glib::{MainContext, MainLoop},
    prelude::*,
};
use reqwest::Proxy;
use url::Url;

use super::https_proxy;

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
const LOOKUP_FAILED: &str = "无法读取系统代理设置。";

pub(super) fn lookup(target: &Url) -> Result<Option<Proxy>, String> {
    let context = resolver_context().ok_or(LOOKUP_FAILED)?;
    let target = target.origin().ascii_serialization();
    let cancellable = Cancellable::new();
    let lookup_cancellable = cancellable.clone();
    let (sender, receiver) = mpsc::channel();
    let task = context.spawn(async move {
        ProxyResolver::default().lookup_async(&target, Some(&lookup_cancellable), move |result| {
            let _ = sender.send(result);
        });
    });
    let proxies = match receiver.recv_timeout(LOOKUP_TIMEOUT) {
        Ok(Ok(proxies)) => proxies,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            cancellable.cancel();
            task.abort();
            return Err("读取系统代理设置超时。".into());
        }
        Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(LOOKUP_FAILED.into()),
    };
    for endpoint in proxies {
        if endpoint == "direct://" {
            return Ok(None);
        }
        if let Some(proxy) = https_proxy(&endpoint) {
            return Ok(Some(proxy));
        }
    }
    Err("系统代理未提供可用的连接方式。".into())
}

fn resolver_context() -> Option<&'static MainContext> {
    static CONTEXT: OnceLock<Option<MainContext>> = OnceLock::new();
    CONTEXT
        .get_or_init(|| {
            let context = MainContext::new();
            let worker = context.clone();
            thread::Builder::new()
                .name("desktop-proxy".into())
                .spawn(move || {
                    let _ = worker.with_thread_default(|| MainLoop::new(Some(&worker), false).run());
                })
                .ok()?;
            Some(context)
        })
        .as_ref()
}
