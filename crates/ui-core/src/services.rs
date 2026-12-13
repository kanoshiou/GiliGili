use std::sync::Arc;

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
        MemoryPressure::install(cx);
    }
}

pub struct MemoryPressure {
    elevated: bool,
    #[cfg(target_os = "macos")]
    _monitor: gpui_kit::Task<()>,
}

impl Global for MemoryPressure {}

impl MemoryPressure {
    fn install(cx: &mut App) {
        #[cfg(target_os = "macos")]
        let monitor = cx.spawn(async move |cx| {
            use platform::memory_pressure::{Monitor, Pressure};

            let monitor = Monitor::start();
            while let Ok(pressure) = monitor.recv().await {
                cx.update(|cx| {
                    cx.global_mut::<Self>().elevated = pressure == Pressure::Elevated;
                });
            }
        });
        cx.set_global(Self {
            elevated: false,
            #[cfg(target_os = "macos")]
            _monitor: monitor,
        });
    }

    pub fn elevated(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|state| state.elevated)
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
