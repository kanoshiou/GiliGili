use std::time::{Duration, Instant};

use app_core::updates::{Check, DownloadOutcome, DownloadProgress, Release, check_update};
use chrono::{DateTime, Local};
use gpui_kit::{
    App, Div, Global, Task,
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        progress::Progress,
    },
    div,
    prelude::*,
    rems,
};
use platform::updates::{Handoff, UpdateTarget};
use tempfile::NamedTempFile;

use crate::{
    SettingsView, application, local_data,
    ui::{
        settings::{hint, row_inset},
        tabular_numbers,
    },
};

use super::about;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const BYTES_PER_MB: f64 = 1_000_000.;

#[derive(Default)]
pub(crate) struct AppUpdate(State);

impl Global for AppUpdate {}

pub fn init(cx: &mut App) {
    cx.set_global(AppUpdate::default());
}

pub fn check_on_startup(cx: &mut App) {
    if cx.global::<crate::CurrentSettings>().0.auto_check_updates
        && matches!(cx.global::<AppUpdate>().0, State::Idle)
        && supports_automatic_check()
    {
        start_check(cx);
    }
}

pub(super) fn supports_automatic_check() -> bool {
    #[cfg(windows)]
    return matches!(platform::package::is_packaged(), Ok(false));
    #[cfg(not(windows))]
    true
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl AppUpdate {
    pub(super) fn installing(cx: &App) -> bool {
        match cx.global::<Self>().0 {
            State::Installing { .. } => true,
            #[cfg(target_os = "macos")]
            State::Restart(_) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking {
        _task: Task<()>,
    },
    Checked {
        result: Check,
        at: DateTime<Local>,
    },
    Cancelled(Retry),
    Transferring {
        release: Release,
        transfer: Transfer,
        _task: Task<()>,
    },
    Ready {
        release: Release,
        target: UpdateTarget,
        file: NamedTempFile,
    },
    Installing {
        version: String,
        _task: Task<()>,
    },
    Failed {
        detail: String,
        retry: Retry,
    },
    #[cfg(target_os = "macos")]
    Restart(std::path::PathBuf),
}

impl State {
    fn cancel(&mut self) {
        *self = match std::mem::take(self) {
            Self::Checking { .. } => Self::Cancelled(Retry::Check),
            Self::Transferring { release, .. } | Self::Ready { release, .. } => {
                Self::Cancelled(Retry::Download(release))
            }
            other => other,
        };
    }

    fn take_download(&mut self) -> Option<Release> {
        match std::mem::take(self) {
            Self::Checked {
                result: Check::Available(release @ Release { package: Some(_), .. }),
                ..
            }
            | Self::Cancelled(Retry::Download(release))
            | Self::Failed { retry: Retry::Download(release), .. } => Some(release),
            other => {
                *self = other;
                None
            }
        }
    }
}

enum Transfer {
    SelectingSource,
    Downloading { received: u64, total: u64, rate: f64 },
    Verifying,
}

enum Retry {
    Check,
    Download(Release),
}

enum Bar {
    Download(f64),
    Busy,
}

struct Card {
    status: String,
    action: Option<Button>,
    cancel: Option<Button>,
    notes: Option<Button>,
    bar: Option<Bar>,
}

impl Card {
    fn new(status: impl Into<String>) -> Self {
        Self {
            status: status.into(),
            action: None,
            cancel: None,
            notes: None,
            bar: None,
        }
    }

    fn for_state(state: &State) -> Self {
        match state {
            State::Idle => Self {
                action: Some(check_button()),
                ..Self::new("尚未检查更新")
            },
            State::Checking { .. } => Self {
                cancel: Some(cancel_button("取消检查")),
                ..Self::new("正在检查更新")
            },
            State::Cancelled(Retry::Check) => Self {
                action: Some(check_button()),
                ..Self::new("已取消检查更新")
            },
            State::Checked {
                result: result @ (Check::Current | Check::Unpublished),
                at,
            } => {
                let status = match result {
                    Check::Current => "已是最新版本",
                    _ => "暂无正式发布",
                };
                let format = if at.date_naive() == Local::now().date_naive() {
                    "%H:%M"
                } else {
                    "%Y-%m-%d %H:%M"
                };
                Self {
                    action: Some(check_button()),
                    ..Self::new(format!("{status} · 上次检查于 {}", at.format(format)))
                }
            }
            State::Checked { result: Check::Available(release), .. }
            | State::Cancelled(Retry::Download(release)) => {
                let (detail, action) = if release.package.is_some() {
                    (
                        if matches!(state, State::Cancelled(_)) {
                            "已取消更新"
                        } else {
                            "下载完成后可选择何时重启安装"
                        },
                        update_button()
                            .primary()
                            .label("下载更新")
                            .on_click(|_, _, cx| download_update(cx)),
                    )
                } else {
                    let detail = if UpdateTarget::detect().is_some() {
                        "该版本尚未提供适用的安装包"
                    } else if platform::flatpak_id().is_some() {
                        "请通过 Flatpak 更新，或从发布说明下载新版安装包"
                    } else if cfg!(target_os = "linux") {
                        "请通过系统包管理器更新，或安装 AppImage"
                    } else {
                        "请通过正式发布的安装包更新"
                    };
                    (detail, check_button())
                };
                let url = release.notes_url.clone();
                Self {
                    action: Some(action),
                    notes: Some(
                        Button::new("app-update-notes")
                            .xsmall()
                            .link()
                            .label("更新日志")
                            .child(IconName::ExternalLink)
                            .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                    ),
                    ..Self::new(format!("发现新版本 v{} · {detail}", release.version))
                }
            }
            State::Transferring { release, transfer, .. } => {
                let version = &release.version;
                let mut card = match transfer {
                    Transfer::SelectingSource => Self {
                        bar: Some(Bar::Busy),
                        ..Self::new(format!("正在为 v{version} 选择下载线路"))
                    },
                    Transfer::Downloading { received, total, rate } => {
                        let percent = 100. * *received as f64 / *total as f64;
                        Self {
                            bar: Some(Bar::Download(percent)),
                            ..Self::new(format!(
                                "正在下载 v{version} · {:.1} / {:.1} MB · {:.1} MB/s",
                                *received as f64 / BYTES_PER_MB,
                                *total as f64 / BYTES_PER_MB,
                                rate / BYTES_PER_MB
                            ))
                        }
                    }
                    Transfer::Verifying => Self {
                        bar: Some(Bar::Busy),
                        ..Self::new(format!("正在校验 v{version} · 校验完成后可以重启安装"))
                    },
                };
                card.cancel = Some(cancel_button("取消更新"));
                card
            }
            State::Ready { release, .. } => Self {
                cancel: Some(cancel_button("丢弃安装包")),
                action: Some(
                    update_button()
                        .primary()
                        .label("重启并安装")
                        .on_click(|_, _, cx| install_update(cx)),
                ),
                ..Self::new(format!("v{} 已就绪", release.version))
            },
            State::Installing { version, .. } => Self {
                bar: Some(Bar::Busy),
                ..Self::new(format!("正在安装 v{version} · 完成后将自动重启应用"))
            },
            State::Failed { detail, .. } => Self {
                action: Some(
                    update_button()
                        .secondary()
                        .outline()
                        .label("重试")
                        .on_click(|_, _, cx| retry_update(cx)),
                ),
                ..Self::new(format!("更新失败 · {}", detail.trim_end_matches('。')))
            },
            #[cfg(target_os = "macos")]
            State::Restart(_) => Self {
                action: Some(
                    update_button()
                        .primary()
                        .label("重启应用")
                        .on_click(|_, _, cx| restart(cx)),
                ),
                ..Self::new("更新已安装 · 重启后生效")
            },
        }
    }

    fn render(self, failed: bool, cx: &App) -> Div {
        let (progress, percent) = self.bar.map_or((None, None), |bar| {
            let (value, loading, percent, label) = match bar {
                Bar::Download(value) => (
                    value as f32,
                    false,
                    Some(hint(format!("{}%", value.floor() as u32), cx)),
                    "更新下载进度",
                ),
                Bar::Busy => (0., true, None, "正在处理更新"),
            };
            (
                Some(
                    Progress::new("app-update-progress")
                        .xsmall()
                        .rounded_full()
                        .mt_1p5()
                        .value(value)
                        .loading(loading)
                        .accessibility_label(label),
                ),
                percent,
            )
        });
        let title = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .child(about::identity(format!("v{VERSION}"), cx))
            .children(self.notes);
        let status = hint(self.status, cx).when(failed, |status| status.text_color(cx.theme().danger));
        row_inset()
            .flex()
            .flex_col()
            .font_features(tabular_numbers())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w(rems(12.))
                            .max_w_full()
                            .child(about::logo())
                            .child(div().min_w_0().child(title)),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .max_w_full()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .items_center()
                            .gap_2()
                            .child(status.min_w_0().max_w_full())
                            .children(percent)
                            .children(self.cancel)
                            .children(self.action),
                    ),
            )
            .children(progress)
    }
}

impl SettingsView {
    pub(super) fn update_card(&self, cx: &Context<Self>) -> Div {
        let state = &cx.global::<AppUpdate>().0;
        #[cfg(windows)]
        if platform::package::is_packaged().unwrap_or(false) {
            return Card {
                action: Some(check_button().label("打开 Microsoft Store")),
                ..Card::new("更新由 Microsoft Store 管理")
            }
            .render(false, cx);
        }
        Card::for_state(state).render(matches!(state, State::Failed { .. }), cx)
    }
}

fn update_button() -> Button {
    Button::new("app-update").small().font_features(tabular_numbers())
}

fn cancel_button(label: &'static str) -> Button {
    Button::new("cancel-app-update")
        .small()
        .secondary()
        .outline()
        .label(label)
        .on_click(|_, _, cx| cx.update_global::<AppUpdate, _>(|update, _| update.0.cancel()))
}

fn check_button() -> Button {
    update_button()
        .secondary()
        .outline()
        .label("检查更新")
        .on_click(|_, _, cx| check(cx))
}

pub fn check(cx: &mut App) {
    #[cfg(windows)]
    if platform::package::is_packaged().unwrap_or(false) {
        cx.open_url("ms-windows-store://downloadsandupdates");
        return;
    }

    start_check(cx);
}

fn start_check(cx: &mut App) {
    if !matches!(
        cx.global::<AppUpdate>().0,
        State::Idle | State::Checked { .. } | State::Cancelled(_) | State::Failed { .. }
    ) {
        return;
    }
    let app = application(cx);
    let task = cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                let kind = UpdateTarget::detect().map(|target| target.package_kind());
                check_update(app.updates(), VERSION, kind)
            })
            .await;
        cx.update(|cx| {
            let state = match result {
                Ok(result) => State::Checked { result, at: Local::now() },
                Err(error) => failure("检查更新失败", error, Retry::Check, cx),
            };
            cx.set_global(AppUpdate(state));
        });
    });
    cx.set_global(AppUpdate(State::Checking { _task: task }));
}

fn retry_update(cx: &mut App) {
    match &cx.global::<AppUpdate>().0 {
        State::Failed { retry: Retry::Check, .. } => check(cx),
        State::Failed { retry: Retry::Download(_), .. } => download_update(cx),
        _ => {}
    }
}

fn download_update(cx: &mut App) {
    let Some(release) = cx.update_global::<AppUpdate, _>(|state, _| state.0.take_download()) else {
        return;
    };
    let Some(package) = release.package.clone() else {
        return;
    };
    let total = package.size;
    let app = application(cx);
    let task = cx.spawn(async move |cx| {
        let (tx, rx) = async_channel::bounded(1);
        let download = cx.background_executor().spawn(async move {
            let target = UpdateTarget::detect().ok_or("找不到应用安装位置。")?;
            let mut file = target.stage()?;
            let mut last_sample = Instant::now();
            let mut last_received = 0;
            let outcome = app.updates().download_update(
                &package,
                file.as_file_mut(),
                &platform::updates::update_dir()?,
                &|| tx.is_closed(),
                &mut |progress| {
                    let transfer = match progress {
                        DownloadProgress::Downloading { received } => {
                            let now = Instant::now();
                            let elapsed = now.duration_since(last_sample);
                            if elapsed < PROGRESS_INTERVAL {
                                return;
                            }
                            let rate = (received - last_received) as f64 / elapsed.as_secs_f64();
                            last_sample = now;
                            last_received = received;
                            Transfer::Downloading { received, total, rate }
                        }
                        DownloadProgress::Starting { received } => {
                            last_sample = Instant::now();
                            last_received = received;
                            Transfer::Downloading { received, total, rate: 0. }
                        }
                        DownloadProgress::Verifying => Transfer::Verifying,
                    };
                    let _ = tx.force_send(transfer);
                },
            )?;
            Ok::<_, String>(match outcome {
                DownloadOutcome::Verified => Some((target, file)),
                DownloadOutcome::Cancelled => None,
            })
        });
        while let Ok(next) = rx.recv().await {
            cx.update(|cx| {
                cx.update_global::<AppUpdate, _>(|state, _| {
                    if let State::Transferring { transfer, .. } = &mut state.0 {
                        *transfer = next;
                    }
                });
            });
        }
        let result = download.await;
        cx.update(|cx| {
            cx.update_global::<AppUpdate, _>(|state, cx| {
                state.0 = match std::mem::take(&mut state.0) {
                    State::Transferring { release, .. } => match result {
                        Ok(Some((target, file))) => State::Ready { release, target, file },
                        Ok(None) => State::Cancelled(Retry::Download(release)),
                        Err(error) => failure("下载更新失败", error, Retry::Download(release), cx),
                    },
                    other => other,
                };
            });
        });
    });
    cx.set_global(AppUpdate(State::Transferring {
        release,
        transfer: Transfer::SelectingSource,
        _task: task,
    }));
}

fn install_update(cx: &mut App) {
    let Some((release, target, file)) =
        cx.update_global::<AppUpdate, _>(|state, _| match std::mem::take(&mut state.0) {
            State::Ready { release, target, file } => Some((release, target, file)),
            previous => {
                state.0 = previous;
                None
            }
        })
    else {
        return;
    };
    let version = release.version.to_string();
    let task = cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { target.install(file) })
            .await;
        cx.update(|cx| match result {
            #[cfg(any(target_os = "linux", windows))]
            Ok(Handoff::Quit) => cx.quit(),
            #[cfg(target_os = "macos")]
            Ok(Handoff::Restart(path)) => {
                cx.set_global(AppUpdate(State::Restart(path)));
                restart(cx);
            }
            Err(error) => {
                let state = failure("安装更新失败", error, Retry::Download(release), cx);
                cx.set_global(AppUpdate(state));
            }
        });
    });
    cx.set_global(AppUpdate(State::Installing { version, _task: task }));
}

fn failure(operation: &str, detail: String, retry: Retry, cx: &App) -> State {
    local_data(cx).record_error(operation, &detail);
    State::Failed { detail, retry }
}

#[cfg(target_os = "macos")]
fn restart(cx: &mut App) {
    if let State::Restart(path) = &cx.global::<AppUpdate>().0 {
        cx.set_restart_path(path.clone());
        cx.restart();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::updates::Package;

    #[test]
    fn cancelled_check_can_be_repeated_but_installation_cannot_be_interrupted() {
        let mut state = State::Checking { _task: Task::ready(()) };
        assert!(Card::for_state(&state).cancel.is_some());
        state.cancel();
        assert!(matches!(state, State::Cancelled(Retry::Check)));
        let card = Card::for_state(&state);
        assert!(card.cancel.is_none() && card.action.is_some());

        let mut state = State::Installing { version: VERSION.into(), _task: Task::ready(()) };
        assert!(Card::for_state(&state).cancel.is_none());
        state.cancel();
        assert!(matches!(state, State::Installing { .. }));
    }

    #[test]
    fn cancelled_transfers_keep_the_release_for_a_new_download() {
        for transfer in [
            Transfer::SelectingSource,
            Transfer::Downloading { received: 2, total: 5, rate: 1. },
            Transfer::Verifying,
        ] {
            let release = Release {
                version: "1.2.3".parse().unwrap(),
                notes_url: "https://example.com/release".parse().unwrap(),
                package: Some(Box::new(Package {
                    url: "https://example.com/package".parse().unwrap(),
                    size: 5,
                    sha256: [0; 32],
                })),
            };
            let mut state = State::Transferring { release, transfer, _task: Task::ready(()) };
            assert!(Card::for_state(&state).cancel.is_some());
            state.cancel();
            assert!(matches!(state, State::Cancelled(Retry::Download(_))));
            let card = Card::for_state(&state);
            assert!(card.bar.is_none() && card.cancel.is_none() && card.action.is_some());
            let retry = state.take_download().unwrap();
            assert_eq!(retry.version.to_string(), "1.2.3");
            assert_eq!(retry.package.unwrap().size, 5);
        }
    }
}
