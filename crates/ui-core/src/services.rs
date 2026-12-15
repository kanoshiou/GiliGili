use std::{
    cell::Cell,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::{
    Application,
    accounts::Identity,
    backup::LocalData,
    history::{History as HistoryRepository, ResumePoint},
    links::Bvid,
};
use gpui_kit::{App, Global};
use media_core::playback::Backend;

use crate::{incognito::Incognito, preferences::Settings};

pub struct Services {
    application: Application,
    local_data: Arc<dyn LocalData<Settings>>,
    playback_backend: Arc<dyn Backend>,
}

impl Global for Services {}

impl Services {
    pub fn install(
        application: Application,
        local_data: Arc<dyn LocalData<Settings>>,
        playback_backend: Arc<dyn Backend>,
        cx: &mut App,
    ) {
        cx.set_global(Self { application, local_data, playback_backend });
        CachePolicy::install(cx);
        cx.observe_global::<ReclaimCaches>(|cx| {
            let api = cx.global::<Self>().application.clone();
            cx.background_executor()
                .spawn(async move { api.catalog().release_disk_backed_cache() })
                .detach();
        })
        .detach();
    }
}

pub struct ReclaimCaches;

impl Global for ReclaimCaches {}

pub struct CachePolicy {
    pressure: bool,
    deadline: Cell<Option<Instant>>,
    _monitor: gpui_kit::Task<()>,
}

impl Global for CachePolicy {}

impl CachePolicy {
    const IDLE_DELAY: Duration = Duration::from_secs(120);

    fn install(cx: &mut App) {
        let monitor = cx.spawn(async move |cx| {
            use platform::memory_pressure::{Monitor, Pressure};

            let monitor = Monitor::start();
            while let Ok(pressure) = monitor.recv().await {
                cx.update(|cx| Self::set_pressure(pressure == Pressure::Elevated, cx));
            }
            cx.update(|cx| Self::set_pressure(false, cx));
        });
        cx.set_global(Self {
            pressure: false,
            deadline: Cell::default(),
            _monitor: monitor,
        });
        Self::record_activity(cx);
    }

    fn set_pressure(pressure: bool, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        if !std::mem::replace(&mut state.pressure, pressure) && pressure {
            cx.set_global(ReclaimCaches);
        }
    }

    pub fn constrained(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|state| state.pressure || state.deadline.get().is_none())
    }

    pub fn record_activity(cx: &App) {
        let Some(state) = cx.try_global::<Self>() else {
            return;
        };
        let deadline = cx.background_executor().now() + Self::IDLE_DELAY;
        if state.deadline.replace(Some(deadline)).is_some() {
            return;
        }
        cx.spawn(async move |cx| {
            let mut due = deadline;
            loop {
                let executor = cx.background_executor();
                executor.timer(due.saturating_duration_since(executor.now())).await;
                let Some(next) = cx.update(|cx| {
                    let deadline = cx.global::<Self>().deadline.get()?;
                    if deadline > cx.background_executor().now() {
                        return Some(deadline);
                    }
                    cx.global::<Self>().deadline.set(None);
                    cx.set_global(ReclaimCaches);
                    None
                }) else {
                    break;
                };
                due = next;
            }
        })
        .detach();
    }
}

pub fn application(cx: &App) -> Application {
    cx.global::<Services>().application.clone()
}

pub fn local_data(cx: &App) -> Arc<dyn LocalData<Settings>> {
    cx.global::<Services>().local_data.clone()
}

pub fn playback_backend(cx: &App) -> Arc<dyn Backend> {
    cx.global::<Services>().playback_backend.clone()
}

pub struct LocalHistory(Result<Box<dyn HistoryRepository>, String>);

impl Global for LocalHistory {}

pub struct WatchedCleared(u64);

impl Global for WatchedCleared {}

impl WatchedCleared {
    pub fn revision(cx: &App) -> u64 {
        cx.try_global::<Self>().map_or(0, |state| state.0)
    }

    pub fn publish(cx: &mut App) {
        cx.set_global(Self(Self::revision(cx).wrapping_add(1)));
    }
}

pub struct CurrentSettings(pub Settings);

impl Global for CurrentSettings {}

impl CurrentSettings {
    pub fn publish(next: Settings, cx: &mut App) {
        let watch_sync_changed = next.watch_sync_enabled() != cx.global::<Self>().0.watch_sync_enabled();
        cx.global_mut::<Self>().0 = next;
        if watch_sync_changed {
            crate::watch_sync::reconcile(cx);
        }
    }
}

pub struct DataWork;

impl Global for DataWork {}

impl DataWork {
    pub fn busy(cx: &App) -> bool {
        cx.has_global::<Self>()
    }
}

impl LocalHistory {
    pub fn open(application: &Application, local: &dyn LocalData<Settings>) -> Self {
        let result = application.history();
        if let Err(error) = &result {
            local.record_error("无法打开本地历史", error);
        }
        Self(result)
    }

    pub fn store(&self) -> Result<&dyn HistoryRepository, String> {
        self.0.as_deref().map_err(String::clone)
    }

    pub fn playback_identity(api: &Application) -> Identity {
        api.watch_sync_uid()
            .ok()
            .flatten()
            .map_or(Identity::Guest, Identity::Saved)
    }

    pub fn recent_playback(cx: &App) -> impl Fn(&Bvid) -> Option<(i64, ResumePoint)> + '_ {
        let store = (!cx.global::<Incognito>().is_enabled())
            .then(|| cx.global::<LocalHistory>().store().ok())
            .flatten();
        let identity = store.map_or(Identity::Guest, |_| Self::playback_identity(&application(cx)));
        move |bvid| {
            let store = store?;
            match identity {
                Identity::Saved(uid) => store.resume_for_account(uid, bvid),
                Identity::Guest => store.resume_with_recency(bvid),
            }
            .ok()
            .flatten()
        }
    }

    pub fn update_player_options(
        &self,
        edit: impl FnOnce(&mut media_core::playback::PlayerOptions),
    ) -> Result<media_core::playback::PlayerOptions, String> {
        let store = self.store()?;
        let mut options = store.player_options().map_err(|error| error.to_string())?;
        edit(&mut options);
        options.normalize();
        store.set_player_options(&options).map_err(|error| error.to_string())?;
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Task, TestAppContext, TestDispatcher};

    #[test]
    fn activity_delays_one_idle_trim_and_does_not_override_system_pressure() {
        let app = TestAppContext::build(TestDispatcher::new(0), None);
        let reclaims = std::rc::Rc::new(Cell::new(0));
        app.update(|cx| {
            let observed = reclaims.clone();
            cx.observe_global::<ReclaimCaches>(move |_| observed.set(observed.get() + 1))
                .detach();
            cx.set_global(CachePolicy {
                pressure: false,
                deadline: Cell::default(),
                _monitor: Task::ready(()),
            });
            CachePolicy::record_activity(cx);
        });
        let advance = |by| {
            app.dispatcher.advance_clock(by);
            app.run_until_parked();
            app.update(|cx| CachePolicy::constrained(cx))
        };
        app.run_until_parked();
        let half = CachePolicy::IDLE_DELAY / 2;
        assert!(!advance(half));
        app.update(|cx| CachePolicy::record_activity(cx));
        assert!(!advance(half));
        assert_eq!(reclaims.get(), 0);
        assert!(advance(half));
        assert_eq!(reclaims.get(), 1);
        assert!(!app.dispatcher.advance_clock_to_next_timer());
        app.update(|cx| {
            CachePolicy::set_pressure(true, cx);
            CachePolicy::record_activity(cx);
            assert!(CachePolicy::constrained(cx));
        });
        assert_eq!(reclaims.get(), 2);
        app.update(|cx| CachePolicy::set_pressure(true, cx));
        app.update(|cx| CachePolicy::set_pressure(false, cx));
        assert_eq!(reclaims.get(), 2);
        assert!(!advance(half));
        assert!(advance(half));
        assert_eq!(reclaims.get(), 3);
    }
}
