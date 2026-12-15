use std::{
    num::NonZeroU64,
    time::{Duration, Instant},
};

use app_core::{
    Application, RequestError, VideoDetail,
    links::{Bvid, VideoLink},
    pgc::PlaybackEpisode,
    streams::{CatalogRequest, PlaybackRestriction, StreamCatalog},
    network::NetworkFailure,
};
use gpui_kit::BackgroundExecutor;
use ui_core::network::{Priority, ReadExecutor, ReadTask};
use media_core::playback::{StartupStage, StartupTrace};

const NEXT_EPISODE_TTL: Duration = Duration::from_secs(60);

pub(super) struct EpisodeMedia {
    pub bvid: Bvid,
    pub cid: NonZeroU64,
    pub episode: Option<PlaybackEpisode>,
    pub restriction: Option<PlaybackRestriction>,
}

pub(super) struct PreparedEpisode {
    pub detail: Option<VideoDetail>,
    pub catalog: PrefetchedCatalog,
}

pub(super) struct NextEpisode {
    link: VideoLink,
    since: Instant,
    task: ReadTask<Option<PreparedEpisode>>,
}

impl NextEpisode {
    pub fn matches(&self, link: &VideoLink) -> bool {
        self.link.id == link.id && self.link.part == link.part && self.since.elapsed() < NEXT_EPISODE_TTL
    }

    pub fn spawn(
        link: VideoLink,
        media: Option<EpisodeMedia>,
        api: Application,
        executor: &BackgroundExecutor,
    ) -> Self {
        let target = link.clone();
        let background = executor.clone();
        let task = executor.spawn_read(Priority::Background, async move {
            let account = api.playback_account().ok()?;
            let (media, detail) = if let Some(media) = media {
                (media, None)
            } else {
                let detail = api
                    .catalog()
                    .detail_for_playback(&target.id, account.cookie.as_ref(), account.authenticated)
                    .ok()?;
                if !detail.matches_id(&target.id)
                    || detail.interactive
                    || detail.redirected_episode.is_some()
                {
                    return None;
                }
                let cid = detail.part(target.part).ok()?.cid;
                (
                    EpisodeMedia {
                        bvid: detail.bvid.clone(),
                        cid,
                        episode: None,
                        restriction: None,
                    },
                    Some(detail),
                )
            };
            let request = CatalogRequest {
                bvid: media.bvid,
                cid: media.cid,
                episode: media.episode,
                episode_restriction: media.restriction,
                account,
                translation: None,
            };
            let catalog =
                PrefetchedCatalog::spawn(request, api, None, &background, Priority::Background);
            Some(PreparedEpisode { detail, catalog })
        });
        Self { link, since: Instant::now(), task }
    }

    pub async fn validated(self) -> Option<Self> {
        let prepared = self.task.await?;
        prepared.detail.as_ref()?;
        Some(Self {
            link: self.link,
            since: self.since,
            task: ReadTask::ready(Some(prepared)),
        })
    }

    pub async fn resolve(self) -> Option<PreparedEpisode> {
        let prepared = self.task.await?;
        (self.since.elapsed() < NEXT_EPISODE_TTL).then_some(prepared)
    }
}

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
        priority: Priority,
    ) -> Self {
        let query = request.clone();
        let task = executor.spawn_read(priority, async move { fetch_catalog(&query, &api, trace) });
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
    fn episode_preparation_matches_the_target_part_and_expires_even_while_paused() {
        let link = VideoLink {
            id: app_core::links::VideoId::Bv(request().bvid),
            part: Some(std::num::NonZeroU32::MIN),
            start: None,
        };
        let mut next = NextEpisode {
            link: link.clone(),
            since: Instant::now(),
            task: ReadTask::ready(None),
        };
        assert!(next.matches(&VideoLink { start: Some(Duration::ZERO), ..link.clone() }));
        assert!(!next.matches(&VideoLink { part: std::num::NonZeroU32::new(2), ..link.clone() }));
        assert!(!next.matches(&VideoLink {
            id: app_core::links::VideoId::Av(NonZeroU64::MIN),
            ..link.clone()
        }));
        next.since -= NEXT_EPISODE_TTL;
        assert!(!next.matches(&link));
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
                episode_restriction: Some(PlaybackRestriction::Membership),
                ..early.clone()
            },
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
