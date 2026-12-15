use std::{
    pin::pin,
    sync::{Arc, LazyLock},
    thread::{self, JoinHandle},
    time::Duration,
};

use app_core::{Application, NetworkPrefs, backup::LocalData};
use futures_util::future::{Either, select};
use gpui_kit::{App, Task};
use ui_core::{preferences::Settings, services::LocalHistory};
use ui_kit::ui::{
    theme::{InterfaceFonts, PreparedInterfaceFonts},
    wallpaper::{PreparedWallpaper, WallpaperFrame},
};

type WallpaperJob = async_channel::Receiver<PreparedWallpaper>;

fn prepare_wallpaper(settings: &Settings) -> Option<WallpaperJob> {
    let path = settings.wallpaper.path.clone()?;
    let adjustments = settings.wallpaper.adjustments;
    if adjustments.blur == 0 {
        return None;
    }
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        let _ = tx.try_send(WallpaperFrame::startup(&path, adjustments));
    });
    Some(rx)
}

pub(super) fn open_with_wallpaper(
    cx: &mut App,
    job: Option<WallpaperJob>,
    create: impl FnOnce(Option<PreparedWallpaper>, &mut App) -> Task<gpui_kit::Result<()>> + 'static,
) -> Task<gpui_kit::Result<()>> {
    let Some(job) = job else { return create(None, cx) };
    if let Ok(result) = job.try_recv() {
        return create(Some(result), cx);
    }
    let deadline = cx.background_executor().timer(Duration::from_secs(3));
    cx.spawn(async move |cx| {
        let result = match select(pin!(job.recv()), deadline).await {
            Either::Left((Ok(result), _)) => result,
            Either::Left((Err(_), _)) => Err("背景图片加载失败，请重新选择"),
            Either::Right(_) => Err("背景图片加载超时，请重新选择"),
        };
        cx.update(|cx| create(Some(result), cx)).await
    })
}

pub(super) struct Data {
    pub settings: Settings,
    pub session: Option<crate::navigation::Session>,
    pub settings_error: Option<String>,
    pub wallpaper: Option<WallpaperJob>,
    pub api: Application,
    pub history: LocalHistory,
}

impl Data {
    fn prepare(
        local: &dyn LocalData<Settings>,
        reset_error: Option<String>,
        connect: impl FnOnce(&NetworkPrefs) -> Result<Application, String>,
    ) -> Result<Self, String> {
        let (mut settings, settings_error) = match local.load_settings() {
            Ok(mut settings) => {
                settings.normalize();
                (settings, reset_error)
            }
            Err(error) => {
                local.record_error("无法读取设置", &error.kind().to_string());
                (
                    Settings {
                        watch_sync_enabled: Some(false),
                        ..Settings::default()
                    },
                    Some(format!("无法读取设置：{error}")),
                )
            }
        };
        let wallpaper = prepare_wallpaper(&settings);
        let api = connect(&settings.network)?;
        if settings.watch_sync_enabled.is_none() {
            let accounts = api.accounts().and_then(|store| store.accounts());
            if accounts.as_ref().map_or(true, |accounts| !accounts.is_empty()) {
                settings.watch_sync_enabled = Some(false);
                if settings_error.is_none()
                    && accounts.is_ok()
                    && let Err(error) = local.save_settings(&settings)
                {
                    local.record_error("无法保存观看同步设置", &error.kind().to_string());
                }
            }
        }
        let session = settings_error
            .is_none()
            .then(|| crate::navigation::Session::read(&api, &settings))
            .flatten();
        Ok(Self {
            settings,
            session,
            settings_error,
            wallpaper,
            history: LocalHistory::open(&api, local),
            api,
        })
    }
}

pub(super) struct Startup {
    data: JoinHandle<Result<Data, String>>,
    fonts: JoinHandle<PreparedInterfaceFonts>,
}

impl Startup {
    pub fn finish(self) -> Result<(Data, PreparedInterfaceFonts), String> {
        let data = join(self.data)?;
        Ok((data, join(self.fonts)))
    }
}

fn join<T>(worker: JoinHandle<T>) -> T {
    worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

pub(super) fn begin(
    local: Arc<dyn LocalData<Settings>>,
    connect: impl FnOnce(&NetworkPrefs) -> Result<Application, String> + Send + 'static,
) -> (gpui_kit::Application, Startup) {
    let after_reset = Arc::new(LazyLock::new(move || {
        let reset_error = local.run_pending_reset().err().map(|error| {
            local.record_error("应用数据重置未完成", &error);
            format!("应用数据重置未完成。{error}")
        });
        (local, reset_error)
    }));
    let prepare = {
        let after_reset = after_reset.clone();
        move || {
            let (local, reset_error) = LazyLock::force(&after_reset);
            Data::prepare(local.as_ref(), reset_error.clone(), connect)
        }
    };
    let (app, data) = start_platform(prepare);
    let fonts = {
        let text = app.text_system();
        thread::spawn(move || {
            let (local, _) = LazyLock::force(&after_reset);
            InterfaceFonts::prepare(local.as_ref(), &text)
        })
    };
    (app, Startup { data, fonts })
}

fn start_platform(
    prepare: impl FnOnce() -> Result<Data, String> + Send + 'static,
) -> (gpui_kit::Application, JoinHandle<Result<Data, String>>) {
    #[cfg(target_os = "linux")]
    {
        let (platform, prepare) =
            gpui_platform_linux::current_platform_with_startup(false, || thread::spawn(prepare));
        (gpui_kit::Application::with_platform(platform), prepare)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let prepare = thread::spawn(prepare);
        (gpui_kit::application(), prepare)
    }
    #[cfg(target_os = "macos")]
    {
        let platform = gpui_platform_macos::MacPlatform::with_initial_window();
        let app = gpui_kit::Application::with_platform(std::rc::Rc::new(platform));
        (app, thread::spawn(prepare))
    }
}
