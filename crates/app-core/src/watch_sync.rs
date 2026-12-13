use std::{
    num::NonZeroU64,
    time::{Duration, Instant},
};

use http::HeaderValue;
use media_core::playback::{Phase, Status};

use crate::{
    Application, RequestError,
    accounts::{AccountScope, Buvid, Identity, Purpose, Session},
    history::{RemotePlaybackActivity, WatchPoint, WatchProgress},
    links::Bvid,
    list::HistoryPosition,
};

const MINIMUM_PLAYBACK: Duration = Duration::from_secs(4);
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
const SAMPLE_JITTER: Duration = Duration::from_millis(150);
const RECENT_WATCH_PAGES: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchReport {
    pub bvid: Bvid,
    pub aid: NonZeroU64,
    pub point: WatchPoint,
}

pub struct RecentWatchPage {
    pub entries: Vec<RemotePlaybackActivity>,
    pub next: Option<HistoryPosition>,
}

pub trait WatchRemote {
    fn recent_watch_page(
        &self,
        after: Option<HistoryPosition>,
        cookie: &HeaderValue,
    ) -> Result<RecentWatchPage, RequestError>;

    fn read_watch_point(
        &self,
        uid: NonZeroU64,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Option<WatchPoint>, RequestError>;

    fn report_watch(
        &self,
        report: &WatchReport,
        cookie: &HeaderValue,
        csrf: &str,
    ) -> Result<(), RequestError>;
}

impl Application {
    pub fn watch_sync_uid(&self) -> Result<Option<NonZeroU64>, RequestError> {
        Ok(self.history_account()?.map(|(session, _)| session.account().mid))
    }

    pub fn recent_watch_history(
        &self,
        uid: NonZeroU64,
        should_continue: impl Fn() -> bool,
    ) -> Result<Vec<RemotePlaybackActivity>, RequestError> {
        let (session, buvid) = self.watch_account(uid)?;
        let cookie = session.cookie_header(buvid.as_ref());
        let mut history = Vec::new();
        let mut positions = Vec::with_capacity(RECENT_WATCH_PAGES);
        for _ in 0..RECENT_WATCH_PAGES {
            if !should_continue() {
                return Ok(history);
            }
            let page = self.remote.recent_watch_page(positions.last().copied(), &cookie)?;
            history.extend(page.entries);
            let Some(next) = page.next.filter(|next| !positions.contains(next)) else {
                break;
            };
            positions.push(next);
        }
        self.watch_account(uid)?;
        Ok(history)
    }

    pub fn watch_shadow(&self, uid: NonZeroU64) -> Result<bool, RequestError> {
        let (session, buvid) = self.watch_account(uid)?;
        self.library().history_paused(&session.cookie_header(buvid.as_ref()))
    }

    pub fn read_watch_point(
        &self,
        uid: NonZeroU64,
        bvid: &Bvid,
        cid: NonZeroU64,
    ) -> Result<Option<WatchPoint>, RequestError> {
        let (session, buvid) = self.watch_account(uid)?;
        self.remote
            .read_watch_point(uid, bvid, cid, &session.cookie_header(buvid.as_ref()))
    }

    pub fn report_watch(&self, uid: NonZeroU64, report: &WatchReport) -> Result<(), RequestError> {
        let (session, buvid) = self.watch_account(uid)?;
        let csrf = session
            .csrf()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| RequestError::SignIn("当前登录缺少 CSRF 凭据，请重新登录。".into()))?;
        self.remote
            .report_watch(report, &session.cookie_header(buvid.as_ref()), csrf)?;
        self.invalidate_history(uid);
        Ok(())
    }

    fn history_account(&self) -> Result<Option<(Session, Option<Buvid>)>, RequestError> {
        let selection = self
            .read_account(Purpose::History, AccountScope::SavedOnly)
            .map_err(|error| Purpose::History.read_error(error))?;
        let Identity::Saved(uid) = selection.identity else {
            return Ok(None);
        };
        let session = selection
            .session
            .filter(|session| session.account().mid == uid)
            .ok_or_else(|| RequestError::SignIn("观看记录账号的登录不可用，请重新登录。".into()))?;
        Ok(Some((session, selection.buvid)))
    }

    fn watch_account(&self, uid: NonZeroU64) -> Result<(Session, Option<Buvid>), RequestError> {
        self.history_account()?
            .filter(|(session, _)| session.account().mid == uid)
            .ok_or_else(|| RequestError::Unavailable("观看记录账号已切换。".into()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResumeMerge {
    KeepLocal,
    UseRemote(WatchPoint),
    Conflict,
}

pub fn merge_resume(
    local: Option<WatchPoint>,
    base: Option<WatchPoint>,
    remote: Option<WatchPoint>,
) -> ResumeMerge {
    let Some(remote) = remote else {
        return ResumeMerge::KeepLocal;
    };
    let Some(local) = local else {
        return ResumeMerge::UseRemote(remote);
    };
    let Some(base) = base else {
        return ResumeMerge::KeepLocal;
    };
    if same_checkpoint(local, remote) || same_checkpoint(base, remote) {
        ResumeMerge::KeepLocal
    } else if same_checkpoint(base, local) {
        ResumeMerge::UseRemote(remote)
    } else {
        ResumeMerge::Conflict
    }
}

pub fn same_checkpoint(left: WatchPoint, right: WatchPoint) -> bool {
    left.cid == right.cid
        && match (left.progress, right.progress) {
            (WatchProgress::At(left), WatchProgress::At(right)) => left.as_secs() == right.as_secs(),
            (WatchProgress::Completed, WatchProgress::Completed) => true,
            _ => false,
        }
}

#[derive(Default)]
pub struct WatchSession {
    playing: Option<PlaybackSample>,
    played: Duration,
    staged: Option<Duration>,
    checkpoint: Option<Checkpoint>,
    ended_at_revision: Option<u64>,
}

struct PlaybackSample {
    at: Instant,
    position: Duration,
    revision: u64,
    speed: f64,
}

impl PlaybackSample {
    fn advance_to(&self, next: &Self) -> Option<Duration> {
        if self.revision != next.revision || self.speed != next.speed {
            return None;
        }
        let wall_time = next.at.checked_duration_since(self.at)?;
        let advance = next.position.checked_sub(self.position)?;
        let played = Duration::try_from_secs_f64(advance.as_secs_f64() / self.speed).ok()?;
        (played <= wall_time.saturating_add(SAMPLE_JITTER)).then_some(played.min(wall_time))
    }
}

struct Checkpoint {
    played: Duration,
    position: Duration,
}

impl WatchSession {
    pub fn observe(&mut self, now: Instant, status: &Status) -> Option<WatchProgress> {
        let previous = self.playing.take();
        let position = status.confirmed_position?;
        if let Some(ended_at_revision) = self.ended_at_revision {
            if status.seek_revision <= ended_at_revision
                || !matches!(status.phase, Phase::Playing | Phase::Paused)
            {
                return None;
            }
            *self = Self::default();
        }

        if status.speed.is_finite()
            && status.speed > 0.
            && matches!(status.phase, Phase::Playing | Phase::Paused | Phase::Buffering | Phase::Ended)
        {
            let sample = PlaybackSample {
                at: now,
                position,
                revision: status.seek_revision,
                speed: status.speed,
            };
            if let Some(played) = previous.and_then(|previous| previous.advance_to(&sample)) {
                self.played = self.played.saturating_add(played);
            }
            if status.phase == Phase::Playing {
                self.playing = Some(sample);
            }
        }

        match status.phase {
            Phase::Playing => {
                self.staged = Some(position);
                if self
                    .checkpoint
                    .as_ref()
                    .is_none_or(|checkpoint| self.played - checkpoint.played >= CHECKPOINT_INTERVAL)
                {
                    self.emit_checkpoint()
                } else {
                    None
                }
            }
            Phase::Paused => {
                self.staged = Some(position);
                self.flush()
            }
            Phase::Ended => {
                self.staged = None;
                self.ended_at_revision = Some(status.seek_revision);
                (self.played >= MINIMUM_PLAYBACK).then_some(WatchProgress::Completed)
            }
            Phase::Loading | Phase::Buffering | Phase::Failed(_) => None,
        }
    }

    pub fn suspend(&mut self) {
        self.playing = None;
    }

    pub fn flush(&mut self) -> Option<WatchProgress> {
        self.suspend();
        self.emit_checkpoint()
    }

    fn emit_checkpoint(&mut self) -> Option<WatchProgress> {
        let position = self.staged?;
        if self.played < MINIMUM_PLAYBACK
            || self
                .checkpoint
                .as_ref()
                .is_some_and(|checkpoint| checkpoint.position == position)
        {
            return None;
        }
        self.checkpoint = Some(Checkpoint { played: self.played, position });
        Some(WatchProgress::At(position))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn status(phase: Phase, position: u64, seek_revision: u64, speed: f64) -> Status {
        Status {
            phase,
            confirmed_position: Some(millis(position)),
            seek_revision,
            speed,
            ..Status::default()
        }
    }

    #[test]
    fn threshold_uses_actual_play_time_at_the_current_speed() {
        let mut session = WatchSession::default();
        let start = Instant::now();
        let mut observe = |elapsed, position| {
            session.observe(start + millis(elapsed), &status(Phase::Playing, position, 0, 2.))
        };
        assert_eq!(observe(0, 120_000), None);
        assert_eq!(observe(3_999, 127_998), None);
        assert_eq!(observe(4_000, 128_000), Some(WatchProgress::At(millis(128_000))));
        assert_eq!(observe(33_999, 187_998), None);
        assert_eq!(observe(34_000, 188_000), Some(WatchProgress::At(millis(188_000))));
    }

    #[test]
    fn pauses_seeks_stalls_and_suspension_do_not_earn_play_time() {
        let mut session = WatchSession::default();
        let start = Instant::now();
        for (elapsed, phase, position, revision) in [
            (0, Phase::Playing, 5_000, 0),
            (2_000, Phase::Playing, 7_000, 0),
            (12_000, Phase::Paused, 7_000, 0),
            (22_000, Phase::Buffering, 7_000, 0),
            (32_000, Phase::Playing, 50_000, 1),
            (42_000, Phase::Playing, 50_000, 1),
            (42_100, Phase::Playing, 60_000, 1),
            (42_200, Phase::Playing, 55_000, 1),
        ] {
            assert_eq!(
                session.observe(start + millis(elapsed), &status(phase, position, revision, 1.)),
                None
            );
        }
        session.suspend();
        assert_eq!(
            session.observe(start + millis(62_200), &status(Phase::Playing, 75_000, 1, 1.)),
            None
        );
        assert_eq!(
            session.observe(start + millis(64_200), &status(Phase::Playing, 77_000, 1, 1.)),
            Some(WatchProgress::At(millis(77_000)))
        );
    }

    #[test]
    fn pause_and_stop_flush_a_new_confirmed_position_without_duplicates() {
        let mut session = WatchSession::default();
        let start = Instant::now();
        let mut observe = |elapsed, phase, position, revision| {
            session.observe(start + millis(elapsed), &status(phase, position, revision, 1.))
        };
        assert_eq!(observe(0, Phase::Playing, 0, 0), None);
        assert_eq!(
            observe(4_000, Phase::Playing, 4_000, 0),
            Some(WatchProgress::At(millis(4_000)))
        );
        assert_eq!(
            observe(6_000, Phase::Paused, 6_000, 0),
            Some(WatchProgress::At(millis(6_000)))
        );
        assert_eq!(observe(7_000, Phase::Paused, 6_000, 0), None);
        assert_eq!(observe(8_000, Phase::Playing, 15_000, 1), None);
        assert_eq!(observe(9_000, Phase::Playing, 16_000, 1), None);
        session.suspend();
        assert_eq!(session.flush(), Some(WatchProgress::At(millis(16_000))));
        assert_eq!(session.flush(), None);
    }

    #[test]
    fn completion_is_terminal_until_a_confirmed_replay_or_seek() {
        let mut session = WatchSession::default();
        let start = Instant::now();
        let observe = |session: &mut WatchSession, elapsed, phase, position, revision| {
            session.observe(start + millis(elapsed), &status(phase, position, revision, 1.))
        };
        assert_eq!(observe(&mut session, 0, Phase::Playing, 0, 0), None);
        assert_eq!(
            observe(&mut session, 4_000, Phase::Ended, 4_000, 0),
            Some(WatchProgress::Completed)
        );
        session.suspend();
        assert_eq!(session.flush(), None);
        assert_eq!(observe(&mut session, 5_000, Phase::Ended, 4_000, 0), None);
        assert_eq!(observe(&mut session, 6_000, Phase::Playing, 0, 0), None);
        assert_eq!(observe(&mut session, 7_000, Phase::Paused, 1_500, 1), None);
        assert_eq!(session.flush(), None);
        assert_eq!(observe(&mut session, 8_000, Phase::Playing, 0, 2), None);
        assert_eq!(
            observe(&mut session, 12_000, Phase::Playing, 4_000, 2),
            Some(WatchProgress::At(millis(4_000)))
        );
    }

    #[test]
    fn seeking_to_the_end_before_the_threshold_does_not_report() {
        let mut session = WatchSession::default();
        let start = Instant::now();
        assert_eq!(session.observe(start, &status(Phase::Playing, 0, 0, 1.)), None);
        assert_eq!(
            session.observe(start + millis(4_000), &status(Phase::Ended, 90_000, 1, 1.)),
            None
        );
        assert_eq!(session.flush(), None);
    }

    fn point(cid: u64, time: u64) -> WatchPoint {
        WatchPoint {
            cid: NonZeroU64::new(cid).unwrap(),
            progress: WatchProgress::At(millis(time)),
        }
    }

    #[test]
    fn resume_merge_only_adopts_remote_changes_when_local_has_not_also_changed() {
        let base = point(1, 7_000);
        let local = point(1, 7_850);
        let later = point(1, 24_000);
        let other_part = point(2, 7_000);
        let completed = WatchPoint { cid: base.cid, progress: WatchProgress::Completed };
        assert_eq!(merge_resume(Some(local), Some(base), None), ResumeMerge::KeepLocal);
        assert_eq!(merge_resume(None, None, Some(later)), ResumeMerge::UseRemote(later));
        assert_eq!(merge_resume(Some(local), None, Some(base)), ResumeMerge::KeepLocal);
        assert_eq!(merge_resume(Some(local), None, Some(later)), ResumeMerge::KeepLocal);
        assert_eq!(
            merge_resume(Some(local), Some(base), Some(later)),
            ResumeMerge::UseRemote(later)
        );
        assert_eq!(merge_resume(Some(later), Some(base), Some(local)), ResumeMerge::KeepLocal);
        assert_eq!(merge_resume(Some(later), Some(base), Some(other_part)), ResumeMerge::Conflict);
        assert_eq!(
            merge_resume(Some(local), Some(base), Some(completed)),
            ResumeMerge::UseRemote(completed)
        );
        assert_eq!(merge_resume(Some(completed), Some(base), Some(later)), ResumeMerge::Conflict);
    }
}
