use ui_core::services::{DataWork, ReclaimCaches, WatchedCleared};

use app_core::{NetworkPrefs, network::ProxyMode};
use gpui_kit::{
    Context, Div, Entity, Subscription, Window,
    base::input::{InputEvent, InputState},
    component::{
        ActiveTheme, Disableable, Sizable, WindowExt,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    div,
    prelude::*,
    rems,
};

use crate::{
    Incognito, LocalHistory, SettingsView, local_data, cache_path::CachePathEditor,
    preferences::Settings, ui,
};

use crate::ui::settings::{RowLayout, SettingRow, form_status, hint, inset_input};

use super::{
    choices,
    controls::{commit_input, editable_stepper, divided_rows, numeric_input, segmented, step_control},
    settings_input,
};

const MIB: u64 = 1024 * 1024;
const PROXY: &str = "代理地址与端口";
const RETRIES: &str = "重试次数";
const RETRY_DELAY: &str = "重试间隔";
pub(super) const CLEAR_WATCHED: &str = "清除本地已看区间";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyChoice {
    System,
    Manual,
    Direct,
}

impl ProxyChoice {
    fn current(mode: &ProxyMode) -> Self {
        match mode {
            ProxyMode::System => Self::System,
            ProxyMode::Manual(_) => Self::Manual,
            ProxyMode::Direct => Self::Direct,
        }
    }
}

pub(super) fn cache_used(stats: app_core::cache::CacheStats) -> String {
    ui::format_bytes(stats.image_bytes + stats.network_bytes)
}

fn cache_usage(stats: app_core::cache::CacheStats) -> String {
    if stats.max_bytes == 0 {
        return "已停用".into();
    }
    format!("{} / {}", cache_used(stats), ui::format_bytes(stats.max_bytes))
}

pub(crate) struct MaintenanceSettings {
    pub(crate) cache_path: CachePathEditor,
    proxy: Entity<InputState>,
    editing_proxy: bool,
    retry_delay: Entity<InputState>,
    delay_error: Option<String>,
    cache_limit: Entity<InputState>,
    network_error: Option<String>,
    cache_error: Option<String>,
    cache_cleared: bool,
    watched_result: Option<Result<(), ()>>,
    _draft_events: [Subscription; 3],
}

impl MaintenanceSettings {
    pub(super) fn proxy_matches(query: &str) -> bool {
        [
            PROXY,
            "代理模式",
            "直连",
            "跟随系统",
            "手动代理",
            "socks5",
            RETRIES,
            RETRY_DELAY,
        ]
        .iter()
        .any(|label| label.contains(query))
    }

    pub(crate) fn new(settings: &Settings, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let network = &settings.network;
        let proxy =
            settings_input(&proxy_address(network), "http:// 或 socks5://主机:端口", false, window, cx);
        let retry_delay = settings_input(&network.retry_delay_ms.to_string(), "0", false, window, cx);
        let delay_events = commit_input(
            &retry_delay,
            window,
            cx,
            |view| view.maintenance.delay_error = None,
            SettingsView::save_retry_delay,
        );
        let cache_limit =
            settings_input(&(network.cache_max_bytes / MIB).to_string(), "MiB", false, window, cx);
        let proxy_events = commit_input(
            &proxy,
            window,
            cx,
            |view| view.maintenance.network_error = None,
            SettingsView::save_proxy,
        );
        let cache_events = cx.subscribe(&cache_limit, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.maintenance.cache_error = None;
                cx.notify();
            }
        });
        Self {
            cache_path: CachePathEditor::new(window, cx),
            proxy,
            editing_proxy: false,
            retry_delay,
            delay_error: None,
            cache_limit,
            network_error: None,
            cache_error: None,
            cache_cleared: false,
            watched_result: None,
            _draft_events: [proxy_events, delay_events, cache_events],
        }
    }
}

impl SettingsView {
    pub(super) fn network_controls(&self, cx: &Context<Self>) -> Div {
        let opts = &self.maintenance;
        let network = &self.settings.network;
        let mode = if opts.editing_proxy {
            ProxyChoice::Manual
        } else {
            ProxyChoice::current(&network.proxy)
        };
        let selector = segmented(
            "network-proxy-mode",
            [
                (ProxyChoice::System, "跟随系统"),
                (ProxyChoice::Manual, "手动代理"),
                (ProxyChoice::Direct, "直连"),
            ],
            mode,
            SettingsView::select_proxy,
            cx,
        );
        let mut rows = vec![SettingRow::new("代理模式", selector).render(cx)];
        if mode == ProxyChoice::Manual {
            let proxy = inset_input(&opts.proxy, cx)
                .disabled(DataWork::busy(cx))
                .accessibility_id("network-proxy")
                .w_full();
            rows.push(
                SettingRow::new(PROXY, proxy)
                    .layout(RowLayout::Editor)
                    .status(
                        opts.network_error.as_ref().map(|e| {
                            hint(e.clone(), cx).text_color(cx.theme().danger).into_any_element()
                        }),
                    )
                    .render(cx),
            );
        }
        let retries = step_control(
            "network-retries",
            RETRIES,
            network.retry_count.into(),
            (0, NetworkPrefs::MAX_RETRY_COUNT.into(), 1),
            format!("{} 次", network.retry_count),
            |view, next, window, cx| {
                view.edit_settings(window, cx, |s| s.network.retry_count = next as u8)
            },
            cx,
        );
        rows.push(SettingRow::new(RETRIES, retries).help("设为 0 时不重试").render(cx));
        if network.retry_count == 0 {
            return divided_rows(rows, cx);
        }
        let retry_delay = editable_stepper(
            RETRY_DELAY,
            &opts.retry_delay,
            "ms",
            "network-retry-delay",
            (
                network.retry_delay_ms == 0,
                network.retry_delay_ms >= NetworkPrefs::MAX_RETRY_DELAY_MS,
            ),
            |view, increase, window, cx| {
                const STEP_MS: u64 = 50;
                let current = view.settings.network.retry_delay_ms;
                let next = if increase {
                    current.saturating_add(STEP_MS).min(NetworkPrefs::MAX_RETRY_DELAY_MS)
                } else {
                    current.saturating_sub(STEP_MS)
                };
                set_draft(&view.maintenance.retry_delay, next.to_string(), window, cx);
                view.save_retry_delay(window, cx);
            },
            cx,
        );
        rows.push(
            SettingRow::new(RETRY_DELAY, retry_delay)
                .status(
                    opts.delay_error
                        .as_ref()
                        .map(|e| hint(e.clone(), cx).text_color(cx.theme().danger).into_any_element()),
                )
                .render(cx),
        );
        divided_rows(rows, cx)
    }

    pub(super) fn request_cache_usage(&self, cx: &Context<Self>) -> ([Div; 3], Div) {
        let api = crate::application(cx);
        let stats = api.catalog().cache_stats();
        let snapshots = api.snapshots().stats();
        let usage = [
            ("HTTP 缓存", cache_usage(stats)),
            ("图片内存", ui::format_bytes(ui::decoded_image_cache_bytes(cx))),
            ("页面缓存", ui::format_bytes(snapshots.bytes)),
        ]
        .map(|(label, value)| SettingRow::new(label, hint(value, cx)).render(cx));
        let actions = choices([
            Button::new("refresh-request-cache")
                .secondary()
                .outline()
                .small()
                .label("刷新")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.maintenance.cache_cleared = false;
                    cx.notify();
                })),
            Button::new("clear-request-cache")
                .danger()
                .outline()
                .small()
                .label("清除缓存")
                .tooltip("清除 HTTP 缓存、图片内存和页面缓存，保留离线下载")
                .on_click(cx.listener(|view, _, window, cx| {
                    let api = crate::application(cx);
                    api.catalog().clear_cache();
                    api.snapshots().clear();
                    ui::clear_cover_assets(window, cx);
                    cx.set_global(ReclaimCaches);
                    view.maintenance.cache_cleared = true;
                    cx.notify();
                })),
        ]);
        let actions = ui::settings::action_flow()
            .children(self.maintenance.cache_cleared.then(|| hint("已清除缓存", cx)))
            .child(actions);
        (usage, actions)
    }

    pub(super) fn request_cache_limit(&self, cx: &Context<Self>) -> (Div, Div) {
        let limit = self.settings.network.cache_max_bytes / MIB;
        let input = &self.maintenance.cache_limit;
        let changed = input.read(cx).value().trim() != limit.to_string();
        let status = form_status(
            changed,
            self.maintenance.cache_error.as_deref(),
            "立即生效 · 设为 0 即清空并停用",
            cx,
        );
        let apply = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                numeric_input(input, "MiB", cx)
                    .w(rems(9.))
                    .max_w_full()
                    .accessibility_id("request-cache-limit"),
            )
            .child(
                Button::new("save-request-cache-limit")
                    .secondary()
                    .outline()
                    .small()
                    .label("应用")
                    .disabled(!changed || DataWork::busy(cx))
                    .on_click(cx.listener(|view, _, window, cx| view.save_cache_limit(window, cx))),
            );
        (status, apply)
    }

    pub(super) fn watched_coverage_row(&self, cx: &Context<Self>) -> Div {
        let incognito = cx.global::<Incognito>().is_enabled();
        let status = if incognito {
            Some(hint("无痕模式下不可用", cx))
        } else {
            self.maintenance.watched_result.map(|result| match result {
                Ok(()) => hint("已清除本地已看区间", cx),
                Err(()) => hint("无法清除本地已看区间", cx).text_color(cx.theme().danger),
            })
        };
        let button = Button::new("clear-watched-coverage")
            .danger()
            .outline()
            .small()
            .label("清除标记…")
            .accessibility_label(CLEAR_WATCHED)
            .disabled(incognito || DataWork::busy(cx))
            .on_click(cx.listener(|_, _, window, cx| {
                let view = cx.weak_entity();
                window.open_alert_dialog(cx, move |dialog, _, _| {
                    let view = view.clone();
                    dialog
                        .confirm()
                        .centered()
                        .title(CLEAR_WATCHED)
                        .description("此操作清除所有账号在本机记录的已看区间，不会清除续播位置、离线文件或 B 站观看记录。")
                        .ok_text("清除")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("取消")
                        .cancel_variant(ButtonVariant::Ghost)
                        .on_ok(move |_, _, cx| {
                            if cx.global::<Incognito>().is_enabled() || DataWork::busy(cx) {
                                return true;
                            }
                            let result = cx.global::<LocalHistory>().store().and_then(|store| {
                                store.clear_watched_coverage().map_err(|error| error.to_string())
                            });
                            match &result {
                                Ok(()) => WatchedCleared::publish(cx),
                                Err(error) => local_data(cx).record_error("无法清除本地已看区间", error),
                            }
                            let _ = view.update(cx, |view, cx| {
                                view.maintenance.watched_result = Some(result.map_err(|_| ()));
                                cx.notify();
                            });
                            true
                        })
                });
            }));
        SettingRow::new("本地已看区间", button)
            .help("清除所有账号的进度条已看标记，保留续播位置与 B 站观看记录")
            .status(status.map(|status| status.into_any_element()))
            .render(cx)
    }

    fn save_retry_delay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx) {
            return;
        }
        let value = self.maintenance.retry_delay.read(cx).value();
        self.maintenance.delay_error = value
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|delay| *delay <= NetworkPrefs::MAX_RETRY_DELAY_MS)
            .ok_or_else(|| format!("重试间隔应在 0 至 {} 毫秒之间。", NetworkPrefs::MAX_RETRY_DELAY_MS))
            .and_then(|delay| {
                if delay == self.settings.network.retry_delay_ms {
                    return Ok(());
                }
                self.try_edit_settings(window, cx, |s| s.network.retry_delay_ms = delay)
            })
            .err();
        cx.notify();
    }

    fn select_proxy(&mut self, choice: ProxyChoice, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx) {
            return;
        }
        self.maintenance.network_error = None;
        self.maintenance.editing_proxy = choice == ProxyChoice::Manual;
        let mode = match choice {
            ProxyChoice::System => ProxyMode::System,
            ProxyChoice::Direct => ProxyMode::Direct,
            ProxyChoice::Manual => {
                if self.maintenance.proxy.read(cx).value().trim().is_empty() {
                    cx.notify();
                } else {
                    self.save_proxy(window, cx);
                }
                return;
            }
        };
        self.edit_settings(window, cx, |s| s.network.proxy = mode);
    }

    fn save_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx)
            || (!self.maintenance.editing_proxy
                && !matches!(self.settings.network.proxy, ProxyMode::Manual(_)))
        {
            return;
        }
        let value = self.maintenance.proxy.read(cx).value();
        self.maintenance.network_error = value
            .parse()
            .map(ProxyMode::Manual)
            .map_err(str::to_owned)
            .and_then(|proxy| {
                if proxy != self.settings.network.proxy {
                    self.try_edit_settings(window, cx, |s| s.network.proxy = proxy)?;
                }
                self.maintenance.editing_proxy = false;
                set_draft(&self.maintenance.proxy, proxy_address(&self.settings.network), window, cx);
                Ok(())
            })
            .err();
        cx.notify();
    }

    fn save_cache_limit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let max = NetworkPrefs::MAX_CACHE_BYTES / MIB;
        let value = self.maintenance.cache_limit.read(cx).value();
        self.maintenance.cache_error = match value.trim().parse::<u64>() {
            Ok(limit) if limit <= max => {
                self.edit_settings(window, cx, |settings| {
                    settings.network.cache_max_bytes = limit * MIB
                });
                if self.settings_error.is_none() {
                    set_draft(
                        &self.maintenance.cache_limit,
                        (self.settings.network.cache_max_bytes / MIB).to_string(),
                        window,
                        cx,
                    );
                }
                None
            }
            _ => Some(format!("缓存上限应在 0 至 {max} MiB 之间。")),
        };
        cx.notify();
    }
}

fn set_draft(
    input: &Entity<InputState>,
    value: String,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    if input.read(cx).value().as_ref() != value.as_str() {
        input.update(cx, |input, cx| input.set_value(value, window, cx));
    }
}

fn proxy_address(prefs: &NetworkPrefs) -> String {
    match &prefs.proxy {
        ProxyMode::Manual(url) => url.to_string(),
        _ => String::new(),
    }
}
