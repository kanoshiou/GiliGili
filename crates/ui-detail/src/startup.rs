use app_core::{
    Application, RequestError,
    network::NetworkFailure,
    streams::{CatalogRequest, StreamCatalog},
};
use gpui_kit::BackgroundExecutor;
use ui_core::network::{Priority, ReadExecutor, ReadTask};
use media_core::playback::{StartupStage, StartupTrace};

pub(super) struct PrefetchedCatalog {
    pub(super) request: CatalogRequest,
    task: ReadTask<Result<StreamCatalog, RequestError>>,
}

impl PrefetchedCatalog {
    pub(super) fn spawn(
        request: CatalogRequest,
        api: Application,
        trace: Option<StartupTrace>,
        executor: &BackgroundExecutor,
    ) -> Self {
        let query = request.clone();
        let task =
            executor.spawn_read(Priority::Playback, async move { fetch_catalog(&query, &api, trace) });
        Self { request, task }
    }
}

pub(super) async fn resolve_catalog(
    prefetched: Option<PrefetchedCatalog>,
    request: &CatalogRequest,
    trace: Option<StartupTrace>,
    fetch: impl FnOnce() -> Result<StreamCatalog, RequestError>,
) -> Result<StreamCatalog, RequestError> {
    let Some(prefetched) = prefetched.filter(|early| early.request == *request) else {
        return fetch();
    };
    let result = prefetched.task.await;
    if matches!(
        result,
        Err(RequestError::Retryable(_)
            | RequestError::Network(NetworkFailure::Timeout | NetworkFailure::Unreachable))
    ) {
        return fetch();
    }
    if let Some(trace) = trace {
        trace.mark(StartupStage::CatalogReused);
    }
    result
}

pub(super) fn fetch_catalog(
    request: &CatalogRequest,
    api: &Application,
    trace: Option<StartupTrace>,
) -> Result<StreamCatalog, RequestError> {
    traced(
        trace,
        StartupStage::CatalogRequested,
        StartupStage::CatalogResolved,
        StartupStage::CatalogFailed,
        || request.fetch(api.streams()),
    )
}

pub(super) fn traced<T, E>(
    trace: Option<StartupTrace>,
    requested: StartupStage,
    resolved: StartupStage,
    failed: StartupStage,
    run: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if let Some(trace) = trace {
        trace.mark(requested);
    }
    let result = run();
    if let Some(trace) = trace {
        trace.mark(if result.is_ok() { resolved } else { failed });
    }
    result
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        num::NonZeroU64,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use app_core::{accounts::PlaybackAccount, links::Bvid, pgc::PlaybackEpisode};
    use http::HeaderValue;

    use super::*;

    fn request() -> CatalogRequest {
        CatalogRequest {
            bvid: Bvid::parse("BV1xx411c7mD").unwrap(),
            cid: NonZeroU64::MIN,
            episode: None,
            episode_restriction: None,
            account: PlaybackAccount {
                uid: Some(NonZeroU64::MIN),
                authenticated: true,
                cookie: Some(HeaderValue::from_static("test=original")),
            },
            translation: None,
        }
    }

    fn selected(
        early: CatalogRequest,
        confirmed: CatalogRequest,
        early_error: RequestError,
    ) -> RequestError {
        let prefetched = PrefetchedCatalog {
            request: early,
            task: ReadTask::ready(Err(early_error)),
        };
        let result = pin!(resolve_catalog(Some(prefetched), &confirmed, None, || {
            Err(RequestError::SignIn("confirmed".into()))
        }))
        .poll(&mut Context::from_waker(Waker::noop()));
        match result {
            Poll::Ready(Err(error)) => error,
            _ => panic!("expected an immediate result"),
        }
    }

    #[test]
    fn confirmed_request_uses_the_in_flight_catalog_without_a_second_fetch() {
        assert!(matches!(
            selected(request(), request(), RequestError::Unavailable("prefetched".into())),
            RequestError::Unavailable(reason) if reason == "prefetched"
        ));
    }

    #[test]
    fn confirmed_request_does_not_repeat_an_offline_prefetch() {
        assert!(matches!(
            selected(request(), request(), RequestError::Network(NetworkFailure::Offline)),
            RequestError::Network(NetworkFailure::Offline)
        ));
    }

    #[test]
    fn a_transient_prefetch_error_allows_the_confirmed_request() {
        assert!(matches!(
            selected(request(), request(), RequestError::Retryable("prefetch timeout".into())),
            RequestError::SignIn(reason) if reason == "confirmed"
        ));
    }

    #[test]
    fn different_part_episode_or_account_fetches_the_confirmed_catalog() {
        let early = request();
        for confirmed in [
            CatalogRequest { cid: NonZeroU64::new(2).unwrap(), ..early.clone() },
            CatalogRequest {
                episode: Some(PlaybackEpisode::Bangumi(NonZeroU64::MIN)),
                ..early.clone()
            },
            CatalogRequest {
                account: PlaybackAccount {
                    cookie: Some(HeaderValue::from_static("test=renewed")),
                    ..early.account.clone()
                },
                ..early.clone()
            },
        ] {
            assert!(matches!(
                selected(early.clone(), confirmed, RequestError::Unavailable("prefetched".into())),
                RequestError::SignIn(reason) if reason == "confirmed"
            ));
        }
    }
}
