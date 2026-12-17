use std::{
    net::{SocketAddr, ToSocketAddrs},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use hickory_resolver::{TokioResolver, config::LookupIpStrategy};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::Semaphore;

const FALLBACK_AFTER: Duration = Duration::from_secs(2);
const RELOAD_AFTER: Duration = Duration::from_secs(5);
static NATIVE_LOOKUPS: Semaphore = Semaphore::const_new(4);

#[derive(Default)]
pub(super) struct BilibiliDns(Arc<HickoryDns>);

impl Resolve for BilibiliDns {
    fn resolve(&self, name: Name) -> Resolving {
        let hickory = self.0.clone();
        Box::pin(async move {
            let host = name.as_str();
            if uses_hickory(host)
                && let Some(addrs) = hickory.resolve(host).await
            {
                return Ok(addrs);
            }
            let permit = NATIVE_LOOKUPS.acquire().await?;
            let addrs = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                (name.as_str(), 0).to_socket_addrs()
            })
            .await??;
            Ok(Box::new(addrs) as Addrs)
        })
    }
}

#[derive(Default)]
struct HickoryDns(Mutex<HickoryState>);

#[derive(Default)]
enum HickoryState {
    #[default]
    Uninitialized,
    Active(Arc<TokioResolver>),
    RetryAt(Instant),
}

impl HickoryDns {
    async fn resolve(&self, host: &str) -> Option<Addrs> {
        let resolver = self.resolver()?;
        let name = format!("{}.", host.trim_end_matches('.'));
        match tokio::time::timeout(FALLBACK_AFTER, resolver.lookup_ip(name)).await {
            Ok(Ok(lookup)) => {
                let addrs = lookup.iter().map(|ip| SocketAddr::new(ip, 0)).collect::<Vec<_>>();
                (!addrs.is_empty()).then(|| Box::new(addrs.into_iter()) as Addrs)
            }
            Ok(Err(error)) if error.is_no_records_found() => None,
            _ => {
                let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                if matches!(&*state, HickoryState::Active(active) if Arc::ptr_eq(active, &resolver)) {
                    *state = HickoryState::RetryAt(Instant::now() + RELOAD_AFTER);
                }
                None
            }
        }
    }

    fn resolver(&self) -> Option<Arc<TokioResolver>> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &*state {
            HickoryState::Active(resolver) => return Some(resolver.clone()),
            HickoryState::RetryAt(next) if *next > Instant::now() => return None,
            _ => {}
        }
        let resolver = system_hickory().map(Arc::new);
        *state = match &resolver {
            Some(resolver) => HickoryState::Active(resolver.clone()),
            None => HickoryState::RetryAt(Instant::now() + RELOAD_AFTER),
        };
        resolver
    }
}

fn system_hickory() -> Option<TokioResolver> {
    let mut builder = TokioResolver::builder_tokio().ok()?;
    let options = builder.options_mut();
    options.ip_strategy = LookupIpStrategy::Ipv6AndIpv4;
    #[cfg(windows)]
    {
        options.os_port_selection = true;
    }
    builder.build().ok()
}

fn uses_hickory(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    ["bilibili.com", "hdslb.com"].into_iter().any(|domain| {
        host == domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.'))
    })
}
