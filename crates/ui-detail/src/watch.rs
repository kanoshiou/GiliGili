use ui_core::network::{Priority, ReadExecutor};
use std::{
    future::{Future, poll_fn},
    num::{NonZeroU32, NonZeroU64},
    pin::pin,
    task::Poll,
    time::{Duration, Instant},
};

use app_core::{
    Application, VideoDetail,
    accounts::{Identity, Purpose},
    history::{LocalWatch, ResumePoint, WatchPoint, WatchProgress},
    links::Bvid,
    watch_sync::{ResumeMerge, WatchReport, WatchSession, merge_resume},
};
use gpui_kit::{App, BackgroundExecutor};
use media_core::playback::Status;

use ui_core::{accounts::AccountChanges, services::LocalHistory, watch_sync};

use super::{PlaybackStart, StartPosition};

const RESUME_TIMEOUT: Duration = Duration::from_millis(1200);

pub(super) fn local_position(bvid: &Bvid, cx: &App) -> Result<Option<ResumePoint>, String> {
    let store = cx.global::<LocalHistory>().store()?;
    if let Identity::Saved(uid) = LocalHistory::playback_identity(&ui_core::services::application(cx)) {
        return store
            .resume_for_account(uid, bvid)
            .map(|point| point.map(|(_, point)| point))
            .map_err(|error| error.to_string());
    }
    store.resume(bvid).map_err(|error| error.to_string())
}

fn resume_point(local: LocalWatch) -> Option<ResumePoint> {
    let WatchProgress::At(position) = local.point.progress else {
        return None;
    };
    (!position.is_zero()).then_some(ResumePoint { cid: local.point.cid, part: local.part, position })
}

#[derive(Clone, Copy)]
struct Part {
    number: NonZeroU32,
    cid: NonZeroU64,
    duration: Option<Duration>,
}

pub(super) struct Plan {
    bvid: Bvid,
    aid: Option<NonZeroU64>,
    parts: Vec<Part>,
    cid: NonZeroU64,
    fixed_part: bool,
    resume: bool,
    scope: Option<watch_sync::Scope>,
    revision: u64,
}

pub(super) struct Decision {
    pub(super) tracking: Tracking,
    pub(super) resume: Option<PlaybackStart>,
    pub(super) conflict: bool,
}

impl Plan {
    pub(super) fn new(
        video: &VideoDetail,
        cid: NonZeroU64,
        fixed_part: bool,
        resume: bool,
        cx: &App,
    ) -> Self {
        Self {
            bvid: video.bvid.clone(),
            aid: video.aid(),
            parts: video
                .parts()
                .iter()
                .map(|part| Part {
                    number: part.number,
                    cid: part.cid,
                    duration: part.duration,
                })
                .collect(),
            cid,
            fixed_part,
            resume,
            scope: watch_sync::scope(cx),
            revision: AccountChanges::revision(cx, Purpose::History),
        }
    }

    pub(super) async fn resolve(
        self,
        api: &Application,
        executor: &BackgroundExecutor,
    ) -> Option<Decision> {
        let Identity::Saved(uid) = LocalHistory::playback_identity(api) else {
            return None;
        };
        let mut resume = None;
        let mut conflict = false;
        let saved = api
            .history()
            .ok()
            .and_then(|store| store.account_resume(uid, &self.bvid).ok())
            .unwrap_or_default();
        if self.can_merge() {
            let local = saved
                .local
                .and_then(|value| self.selection(value.point).map(|_| value.point));
            let remote = self
                .fetch(api, uid, executor)
                .await
                .filter(|point| self.selection(*point).is_some());
            match merge_resume(local, saved.last_synced, remote) {
                ResumeMerge::UseRemote(point) => resume = self.selection(point),
                ResumeMerge::KeepLocal => resume = local.and_then(|point| self.selection(point)),
                ResumeMerge::Conflict => {
                    resume = local.and_then(|point| self.selection(point));
                    conflict = true;
                }
            }
        }
        let active = resume.map_or(self.cid, |selection| selection.cid);
        let part = self.parts.iter().find(|part| part.cid == active)?.number;
        let tracking = Tracking {
            uid,
            bvid: self.bvid,
            aid: self.aid,
            cid: active,
            part,
            saved: saved
                .local
                .filter(|entry| entry.point.cid == active)
                .map(|entry| entry.point.progress),
            scope: self.scope,
            revision: self.revision,
            session: WatchSession::default(),
        };
        Some(Decision { tracking, resume, conflict })
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn can_merge(&self) -> bool {
        self.resume && self.scope.is_some()
    }

    fn selection(&self, point: WatchPoint) -> Option<PlaybackStart> {
        if self.fixed_part && point.cid != self.cid {
            return None;
        }
        let part = self.parts.iter().find(|part| part.cid == point.cid)?;
        let position = match point.progress {
            WatchProgress::At(position) if part.duration.is_some_and(|duration| position > duration) => {
                return None;
            }
            WatchProgress::At(position) if !position.is_zero() => StartPosition::Resume(position),
            _ => StartPosition::Beginning,
        };
        Some(PlaybackStart { cid: part.cid, part: part.number, position })
    }

    async fn fetch(
        &self,
        api: &Application,
        uid: NonZeroU64,
        executor: &BackgroundExecutor,
    ) -> Option<WatchPoint> {
        let api = api.clone();
        let bvid = self.bvid.clone();
        let cid = self.cid;
        let mut request = pin!(executor.spawn_read(Priority::Playback, async move {
            api.read_watch_point(uid, &bvid, cid).ok().flatten()
        }));
        let mut deadline = pin!(executor.timer(RESUME_TIMEOUT));
        poll_fn(|cx| match request.as_mut().poll(cx) {
            Poll::Ready(point) => Poll::Ready(point),
            Poll::Pending if deadline.as_mut().poll(cx).is_ready() => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        })
        .await
    }
}

pub(super) struct Tracking {
    uid: NonZeroU64,
    bvid: Bvid,
    aid: Option<NonZeroU64>,
    cid: NonZeroU64,
    part: NonZeroU32,
    saved: Option<WatchProgress>,
    scope: Option<watch_sync::Scope>,
    revision: u64,
    session: WatchSession,
}

impl Tracking {
    pub(super) fn load_is_current(&self, cx: &App) -> bool {
        AccountChanges::revision(cx, Purpose::History) == self.revision
            && self.scope == watch_sync::scope(cx)
    }

    pub(super) fn save(
        &mut self,
        progress: WatchProgress,
        history: &LocalHistory,
    ) -> Result<Option<ResumePoint>, String> {
        let entry = LocalWatch { point: self.point(progress), part: self.part };
        if self.saved != Some(progress) {
            history
                .store()?
                .save_account_resume(self.uid, &self.bvid, entry)
                .map_err(|error| error.to_string())?;
            self.saved = Some(progress);
        }
        Ok(resume_point(entry))
    }

    pub(super) fn observe(&mut self, status: &Status, valid: bool, cx: &mut App) {
        if !valid {
            self.session.suspend();
        } else if let Some(progress) = self.session.observe(Instant::now(), status) {
            self.enqueue(progress, cx);
        }
    }

    pub(super) fn flush(&mut self, cx: &mut App) {
        if let Some(progress) = self.session.flush() {
            self.enqueue(progress, cx);
        }
        self.session.suspend();
    }

    fn point(&self, progress: WatchProgress) -> WatchPoint {
        WatchPoint { cid: self.cid, progress }
    }

    fn enqueue(&self, progress: WatchProgress, cx: &mut App) {
        if let (Some(scope), Some(aid)) = (self.scope, self.aid) {
            watch_sync::enqueue(
                scope,
                self.uid,
                WatchReport {
                    bvid: self.bvid.clone(),
                    aid,
                    point: self.point(progress),
                },
                cx,
            );
        }
    }
}
