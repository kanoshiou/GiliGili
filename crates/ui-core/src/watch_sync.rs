use crate::network::{Priority, ReadExecutor};
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use app_core::{
    Application, RequestError,
    accounts::Purpose,
    history::{RemotePlaybackActivity, WatchPoint},
    watch_sync::{WatchReport, same_checkpoint},
};
use gpui_kit::{App, Context, Entity, Global, Subscription, Task, prelude::*};

use crate::{
    accounts::AccountChanges,
    incognito::Incognito,
    services::{CurrentSettings, DataWork, LocalHistory, application, local_data},
};

const SHADOW_TTL: Duration = Duration::from_secs(45);
const RECENT_HISTORY_TTL: Duration = Duration::from_secs(15);
const REPORT_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_PENDING: usize = 32;

type MutationResult = Result<(), RequestError>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Policy {
    enabled: bool,
    incognito: bool,
    account_revision: u64,
}

impl Policy {
    fn read(cx: &App) -> Self {
        Self {
            enabled: cx.global::<CurrentSettings>().0.watch_sync_enabled(),
            incognito: cx.global::<Incognito>().is_enabled(),
            account_revision: AccountChanges::revision(cx, Purpose::History),
        }
    }

    fn allows_sync(self) -> bool {
        self.enabled && !self.incognito
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope {
    policy: Policy,
    version: u64,
}

pub struct RecentWatchSnapshot {
    pub uid: NonZeroU64,
    pub loaded_at: Instant,
    pub entries: Vec<RemotePlaybackActivity>,
}

struct RecentWatchHistory {
    uid: NonZeroU64,
    requested_at: Instant,
    snapshot: Option<RecentWatchSnapshot>,
    request: Option<Task<()>>,
}

struct WatchSyncGlobal(Entity<WatchSync>);

impl Global for WatchSyncGlobal {}

pub fn init(cx: &mut App) {
    let sync = cx.new(|cx| WatchSync {
        policy: Policy::read(cx),
        version: 0,
        permit: Arc::new(AtomicBool::new(true)),
        pending: Pending::default(),
        shadow: None,
        recent: None,
        refresh_shadow: false,
        report_error: None,
        active: None,
        retry: None,
        sequence: 0,
        mutation: None,
        data_revision: 0,
        data_revisions: BTreeMap::new(),
        _subscriptions: [
            cx.observe_global::<CurrentSettings>(WatchSync::policy_changed),
            cx.observe_global::<Incognito>(WatchSync::policy_changed),
            cx.observe_global::<AccountChanges>(WatchSync::policy_changed),
        ],
    });
    cx.set_global(WatchSyncGlobal(sync));
    if Policy::read(cx).allows_sync() {
        refresh(false, cx);
    }
}

pub fn global(cx: &App) -> &Entity<WatchSync> {
    &cx.global::<WatchSyncGlobal>().0
}

pub fn reconcile(cx: &mut App) {
    if let Some(sync) = cx.try_global::<WatchSyncGlobal>().map(|sync| sync.0.clone()) {
        sync.update(cx, WatchSync::policy_changed);
    }
}

pub fn onboarding_pending(cx: &App) -> bool {
    cx.global::<CurrentSettings>().0.watch_sync_enabled.is_none()
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> Result<(), String> {
    let mut settings = cx.global::<CurrentSettings>().0.clone();
    settings.watch_sync_enabled = Some(enabled);
    if !enabled {
        CurrentSettings::publish(settings.clone(), cx);
    }
    let save = if cx.has_global::<DataWork>() {
        Err("应用数据操作正在进行，请稍候。".to_owned())
    } else {
        let local = local_data(cx);
        local.save_settings(&settings).map_err(|error| {
            local.record_error("无法保存观看同步设置", &error.kind().to_string());
            error.to_string()
        })
    };
    match save {
        Ok(()) => {
            if enabled {
                CurrentSettings::publish(settings, cx);
            }
            Ok(())
        }
        Err(error) if enabled => Err(format!("无法开启观看同步。{error}")),
        Err(error) => Err(format!("已停止本次运行的观看同步，但设置未保存。{error}")),
    }
}

pub fn scope(cx: &App) -> Option<Scope> {
    let sync = global(cx).read(cx);
    let policy = Policy::read(cx);
    (policy.allows_sync() && policy == sync.policy).then(|| sync.scope())
}

pub fn recent_watch_history(cx: &App) -> Option<&RecentWatchSnapshot> {
    scope(cx)?;
    global(cx).read(cx).recent.as_ref()?.snapshot.as_ref()
}

pub fn refresh_recent_watch_history(uid: NonZeroU64, cx: &mut App) {
    let Some(scope) = scope(cx) else { return };
    global(cx).clone().update(cx, |sync, cx| {
        if sync.recent.as_ref().is_some_and(|recent| {
            recent.uid == uid
                && (recent.request.is_some() || recent.requested_at.elapsed() < RECENT_HISTORY_TTL)
        }) {
            return;
        }
        let api = application(cx);
        let permit = sync.permit.clone();
        let request = cx.background_executor().spawn_read(Priority::Background, async move {
            api.recent_watch_history(uid, || permit.load(Ordering::Acquire))
        });
        let task = cx.spawn(async move |sync, cx| {
            let result = request.await;
            let _ = sync.update(cx, |sync, cx| {
                if scope != sync.scope() || Policy::read(cx) != sync.policy {
                    return;
                }
                let Some(recent) = sync.recent.as_mut().filter(|recent| recent.uid == uid) else {
                    return;
                };
                recent.request.take();
                match result {
                    Ok(entries) => {
                        recent.snapshot =
                            Some(RecentWatchSnapshot { uid, loaded_at: Instant::now(), entries });
                        cx.notify();
                    }
                    Err(error) => {
                        if matches!(error, RequestError::SignIn(_)) && recent.snapshot.take().is_some() {
                            cx.notify();
                        }
                        local_data(cx).record_error("无法读取 B 站观看历史", &error.to_string());
                    }
                }
            });
        });
        let snapshot = sync
            .recent
            .take()
            .filter(|recent| recent.uid == uid)
            .and_then(|recent| recent.snapshot);
        sync.recent = Some(RecentWatchHistory {
            uid,
            requested_at: Instant::now(),
            snapshot,
            request: Some(task),
        });
    });
}

pub fn enqueue(scope: Scope, uid: NonZeroU64, report: WatchReport, cx: &mut App) {
    global(cx).clone().update(cx, |sync, cx| {
        sync.policy_changed(cx);
        if sync.scope() != scope || !sync.policy.allows_sync() || sync.mutating() {
            return;
        }
        if let Some(shadow) = sync.fresh_shadow()
            && !shadow.allows(uid)
        {
            return;
        }
        sync.sequence = sync.sequence.wrapping_add(1);
        sync.retry.take();
        sync.pending.push(Queued {
            uid,
            report,
            sequence: sync.sequence,
            retried: false,
        });
        sync.advance(cx);
    });
}

pub fn refresh(force: bool, cx: &mut App) {
    global(cx).clone().update(cx, |sync, cx| {
        sync.policy_changed(cx);
        if (force || sync.fresh_shadow().is_none())
            && !sync
                .active
                .as_ref()
                .is_some_and(|active| active.phase == Phase::Shadow(sync.scope()))
        {
            sync.refresh_shadow = true;
            sync.advance(cx);
        }
    });
}

pub fn history_watermark(cx: &App) -> u64 {
    global(cx).read(cx).data_revision
}

pub fn history_revision(uid: NonZeroU64, cx: &App) -> u64 {
    global(cx)
        .read(cx)
        .data_revisions
        .get(&uid)
        .copied()
        .unwrap_or_default()
}

pub fn history_paused(uid: NonZeroU64, cx: &App) -> Option<Result<bool, &RequestError>> {
    let sync = global(cx).read(cx);
    let result = &sync.shadow_for_account(cx)?.result;
    match result {
        Ok(Some(shadow)) if shadow.uid == uid => Some(Ok(shadow.paused)),
        Ok(_) => None,
        Err(error) => Some(Err(error)),
    }
}

pub enum Status<'a> {
    Incognito,
    Off,
    Checking,
    SignIn,
    Paused,
    On,
    ShadowFailed(&'a RequestError),
    ReportFailed(&'a RequestError),
}

pub fn status(cx: &App) -> Status<'_> {
    let policy = Policy::read(cx);
    if policy.incognito {
        return Status::Incognito;
    }
    if !policy.enabled {
        return Status::Off;
    }
    let sync = global(cx).read(cx);
    match sync.shadow_for_account(cx).map(|cached| &cached.result) {
        None => Status::Checking,
        Some(Ok(None)) => Status::SignIn,
        Some(Ok(Some(Shadow { paused: true, .. }))) => Status::Paused,
        Some(Ok(Some(_))) => sync.report_error.as_ref().map_or(Status::On, Status::ReportFailed),
        Some(Err(error)) if error.needs_sign_in() => Status::SignIn,
        Some(Err(error)) => Status::ShadowFailed(error),
    }
}

pub fn mutate_history(
    uid: NonZeroU64,
    refresh_shadow: bool,
    request: impl FnOnce(Application) -> MutationResult + Send + 'static,
    cx: &mut App,
) -> Result<async_channel::Receiver<MutationResult>, RequestError> {
    global(cx).clone().update(cx, |sync, cx| {
        sync.policy_changed(cx);
        if sync.mutating() {
            return Err(RequestError::Unavailable("正在处理另一项观看记录操作。".into()));
        }
        let (reply, response) = async_channel::bounded(1);
        sync.retry.take();
        sync.pending.0.retain(|entry| entry.uid != uid);
        sync.mutation = Some(Mutation {
            uid,
            account_revision: sync.policy.account_revision,
            refresh_shadow,
            request: Box::new(request),
            reply,
        });
        sync.advance(cx);
        Ok(response)
    })
}

struct Queued {
    uid: NonZeroU64,
    report: WatchReport,
    sequence: u64,
    retried: bool,
}

#[derive(Default)]
struct Pending(VecDeque<Queued>);

impl Pending {
    fn push(&mut self, next: Queued) {
        if let Some(index) = self
            .0
            .iter()
            .position(|entry| entry.uid == next.uid && entry.report.aid == next.report.aid)
        {
            self.0.remove(index);
        } else if self.0.len() == MAX_PENDING {
            self.0.pop_front();
        }
        self.0.push_back(next);
    }
}

struct Shadow {
    uid: NonZeroU64,
    paused: bool,
}

struct CachedShadow {
    checked_at: Instant,
    result: Result<Option<Shadow>, RequestError>,
}

impl CachedShadow {
    fn allows(&self, uid: NonZeroU64) -> bool {
        matches!(&self.result, Ok(Some(shadow)) if shadow.uid == uid && !shadow.paused)
    }
}

struct Mutation {
    uid: NonZeroU64,
    account_revision: u64,
    refresh_shadow: bool,
    request: Box<dyn FnOnce(Application) -> MutationResult + Send>,
    reply: async_channel::Sender<MutationResult>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Shadow(Scope),
    Report,
    Mutation,
}

struct Active {
    phase: Phase,
    _task: Task<()>,
}

enum Work {
    Shadow(Scope),
    Report(Scope, Queued),
    Mutation(Mutation),
}

enum Finished {
    Canceled,
    Shadow(Scope, Result<Option<Shadow>, RequestError>),
    Report(Scope, Queued, ReportResult),
    Mutation {
        uid: NonZeroU64,
        account_revision: u64,
        refresh_shadow: bool,
        reply: async_channel::Sender<MutationResult>,
        result: MutationResult,
    },
}

enum ReportResult {
    Canceled,
    Failed(RequestError),
    Posted(Option<Result<WatchPoint, RequestError>>),
}

impl Queued {
    fn post(&self, api: &Application, permit: &AtomicBool) -> ReportResult {
        if !permit.load(Ordering::Acquire) {
            return ReportResult::Canceled;
        }
        if let Err(error) = api.report_watch(self.uid, &self.report) {
            return ReportResult::Failed(error);
        }
        if !permit.load(Ordering::Acquire) {
            return ReportResult::Posted(None);
        }
        let point = self.report.point;
        ReportResult::Posted(Some(
            api.read_watch_point(self.uid, &self.report.bvid, point.cid)
                .and_then(|remote| {
                    remote
                        .filter(|remote| same_checkpoint(point, *remote))
                        .ok_or_else(|| RequestError::Unavailable("云端暂未返回本次进度。".into()))
                }),
        ))
    }
}

impl Work {
    fn phase(&self) -> Phase {
        match self {
            Self::Shadow(scope) => Phase::Shadow(*scope),
            Self::Report(..) => Phase::Report,
            Self::Mutation(_) => Phase::Mutation,
        }
    }

    fn run(self, api: Application, permit: &AtomicBool) -> Finished {
        match self {
            Self::Shadow(_) if !permit.load(Ordering::Acquire) => Finished::Canceled,
            Self::Shadow(scope) => Finished::Shadow(
                scope,
                api.watch_sync_uid().and_then(|uid| {
                    uid.map(|uid| api.watch_shadow(uid).map(|paused| Shadow { uid, paused }))
                        .transpose()
                }),
            ),
            Self::Report(scope, queued) => {
                let result = queued.post(&api, permit);
                Finished::Report(scope, queued, result)
            }
            Self::Mutation(Mutation {
                uid,
                account_revision,
                refresh_shadow,
                request,
                reply,
            }) => Finished::Mutation {
                uid,
                account_revision,
                refresh_shadow,
                reply,
                result: request(api),
            },
        }
    }
}

pub struct WatchSync {
    policy: Policy,
    version: u64,
    permit: Arc<AtomicBool>,
    pending: Pending,
    shadow: Option<CachedShadow>,
    recent: Option<RecentWatchHistory>,
    refresh_shadow: bool,
    report_error: Option<RequestError>,
    active: Option<Active>,
    retry: Option<Task<()>>,
    sequence: u64,
    mutation: Option<Mutation>,
    data_revision: u64,
    data_revisions: BTreeMap<NonZeroU64, u64>,
    _subscriptions: [Subscription; 3],
}

impl WatchSync {
    fn scope(&self) -> Scope {
        Scope { policy: self.policy, version: self.version }
    }

    fn shadow_for_account(&self, cx: &App) -> Option<&CachedShadow> {
        (self.policy.account_revision == AccountChanges::revision(cx, Purpose::History))
            .then_some(self.shadow.as_ref())
            .flatten()
    }

    fn fresh_shadow(&self) -> Option<&CachedShadow> {
        self.shadow
            .as_ref()
            .filter(|shadow| shadow.checked_at.elapsed() < SHADOW_TTL)
    }

    fn policy_changed(&mut self, cx: &mut Context<Self>) {
        if self.update_policy(cx) {
            self.advance(cx);
            cx.notify();
        }
    }

    fn update_policy(&mut self, cx: &App) -> bool {
        let next = Policy::read(cx);
        if self.policy == next {
            return false;
        }
        if self.policy.account_revision != next.account_revision
            || (!self.policy.allows_sync() && next.allows_sync())
        {
            self.shadow = None;
        }
        self.policy = next;
        self.version = self.version.wrapping_add(1);
        self.recent = None;
        self.permit.store(false, Ordering::Release);
        self.permit = Arc::new(AtomicBool::new(true));
        self.pending.0.clear();
        self.retry.take();
        self.report_error = None;
        self.refresh_shadow = next.allows_sync();
        true
    }

    fn mutating(&self) -> bool {
        self.mutation.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.phase == Phase::Mutation)
    }

    fn next(&mut self) -> Option<Work> {
        if let Some(mutation) = self.mutation.take() {
            if mutation.account_revision == self.policy.account_revision {
                return Some(Work::Mutation(mutation));
            }
            let _ = mutation
                .reply
                .try_send(Err(RequestError::SignIn("观看记录账号已切换。".into())));
        }
        let has_pending = self.policy.allows_sync() && !self.pending.0.is_empty();
        if std::mem::take(&mut self.refresh_shadow) || (has_pending && self.fresh_shadow().is_none()) {
            return Some(Work::Shadow(self.scope()));
        }
        if !has_pending {
            return None;
        }
        while let Some(queued) = self.pending.0.pop_front() {
            if self.shadow.as_ref().is_some_and(|shadow| shadow.allows(queued.uid)) {
                return Some(Work::Report(self.scope(), queued));
            }
        }
        None
    }

    fn advance(&mut self, cx: &mut Context<Self>) {
        if self.active.is_some() {
            return;
        }
        let Some(work) = self.next() else {
            return;
        };
        let phase = work.phase();
        let api = application(cx);
        let permit = self.permit.clone();
        let request = cx.background_executor().spawn(async move { work.run(api, &permit) });
        let task = cx.spawn(async move |sync, cx| {
            let finished = request.await;
            let _ = sync.update(cx, |sync, cx| sync.finish(finished, cx));
        });
        self.active = Some(Active { phase, _task: task });
    }

    fn finish(&mut self, finished: Finished, cx: &mut Context<Self>) {
        self.active = None;
        self.update_policy(cx);
        match finished {
            Finished::Shadow(scope, result) if self.scope() == scope => {
                let cached = CachedShadow { checked_at: Instant::now(), result };
                self.pending.0.retain(|queued| cached.allows(queued.uid));
                self.shadow = Some(cached);
            }
            Finished::Report(scope, queued, result) => {
                if matches!(result, ReportResult::Posted(_)) {
                    self.bump_data_revision(queued.uid);
                }
                if self.scope() == scope {
                    self.finish_report(scope, queued, result, cx);
                }
            }
            Finished::Mutation {
                uid,
                account_revision,
                refresh_shadow,
                reply,
                result,
            } => {
                if account_revision == self.policy.account_revision {
                    if refresh_shadow {
                        self.shadow = None;
                        self.refresh_shadow = true;
                    }
                    if result.is_ok() {
                        self.bump_data_revision(uid);
                        if self.recent.as_ref().is_some_and(|recent| recent.uid == uid) {
                            self.recent = None;
                        }
                    }
                }
                let _ = reply.try_send(result);
            }
            _ => {}
        }
        self.advance(cx);
        cx.notify();
    }

    fn finish_report(
        &mut self,
        scope: Scope,
        queued: Queued,
        result: ReportResult,
        cx: &mut Context<Self>,
    ) {
        match result {
            ReportResult::Posted(Some(Ok(point))) => {
                let stored = cx.global::<LocalHistory>().store().and_then(|history| {
                    history
                        .save_synced_resume(queued.uid, &queued.report.bvid, point)
                        .map_err(|error| error.to_string())
                });
                if let Err(error) = stored {
                    local_data(cx).record_error("无法保存观看同步基线", &error);
                }
                self.report_error = None;
            }
            ReportResult::Failed(error) if error.needs_sign_in() => {
                self.pending.0.clear();
                self.shadow = Some(CachedShadow { checked_at: Instant::now(), result: Err(error) });
                self.report_error = None;
            }
            ReportResult::Failed(error @ (RequestError::Network(_) | RequestError::Retryable(_))) => {
                self.report_error = Some(error);
                if !queued.retried && queued.sequence == self.sequence && !self.mutating() {
                    self.retry_report(scope, queued, cx);
                }
            }
            ReportResult::Posted(Some(Err(error))) | ReportResult::Failed(error) => {
                self.report_error = Some(error);
            }
            ReportResult::Posted(None) | ReportResult::Canceled => {}
        }
    }

    fn retry_report(&mut self, scope: Scope, mut queued: Queued, cx: &mut Context<Self>) {
        queued.retried = true;
        self.retry = Some(cx.spawn(async move |sync, cx| {
            cx.background_executor().timer(REPORT_RETRY_DELAY).await;
            let _ = sync.update(cx, |sync, cx| {
                sync.retry.take();
                sync.update_policy(cx);
                if sync.scope() == scope && queued.sequence == sync.sequence && !sync.mutating() {
                    sync.pending.push(queued);
                }
                sync.advance(cx);
            });
        }));
    }

    fn bump_data_revision(&mut self, uid: NonZeroU64) {
        self.data_revision += 1;
        self.data_revisions.insert(uid, self.data_revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::{history::WatchProgress, links::Bvid};

    fn id(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).unwrap()
    }

    fn queued(uid: u64, aid: u64, cid: u64) -> Queued {
        let aid = id(aid);
        Queued {
            uid: id(uid),
            sequence: 0,
            retried: false,
            report: WatchReport {
                bvid: Bvid::from_aid(aid).unwrap(),
                aid,
                point: WatchPoint {
                    cid: id(cid),
                    progress: WatchProgress::At(Duration::from_secs(30)),
                },
            },
        }
    }

    #[test]
    fn keeps_latest_parts_in_watch_order_without_merging_accounts() {
        let mut pending = Pending::default();
        pending.push(queued(10, 1, 101));
        pending.push(queued(10, 2, 102));
        pending.push(queued(20, 1, 201));
        pending.push(queued(10, 1, 103));

        let keys: Vec<_> = pending
            .0
            .iter()
            .map(|entry| (entry.uid.get(), entry.report.aid.get(), entry.report.point.cid.get()))
            .collect();

        assert_eq!(keys, [(10, 2, 102), (20, 1, 201), (10, 1, 103)]);
    }

    #[test]
    fn new_videos_evict_the_oldest_pending_snapshot_when_full() {
        let mut pending = Pending::default();
        for aid in 1..=MAX_PENDING as u64 + 1 {
            pending.push(queued(10, aid, aid));
        }

        assert_eq!(pending.0.len(), MAX_PENDING);
        assert_eq!(pending.0[0].report.aid, id(2));
        assert_eq!(pending.0[MAX_PENDING - 1].report.aid, id(MAX_PENDING as u64 + 1));
    }
}
