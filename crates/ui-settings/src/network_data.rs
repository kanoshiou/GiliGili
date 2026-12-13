use app_core::{NetworkPrefs, backup::Format};
use gpui_kit::{Context, Div, Stateful, div, prelude::*};

use crate::{
    Card, DataSettings, RESTART, SettingsDetail, SettingsView,
    controls::{SELECT_WIDTH, choice},
    preferences::media::NetworkProfile,
    maintenance::{CLEAR_WATCHED, MaintenanceSettings},
    ui::settings::{RowLayout, SECTION_GAP, SettingRow, hint, section},
};

const HTTP2: &str = "启用 HTTP/2";
const PATH: &str = "离线缓存目录";
const USAGE: &str = "缓存占用";
const LIMIT: &str = "HTTP 缓存上限";
const SYNC: &str = "手动同步设置与播放偏好";
const ZIP: &str = "完整备份（ZIP）";
const SETTINGS: &str = "仅应用设置";
const ACCOUNTS: &str = "仅登录凭证";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetworkPage {
    Proxy,
    Cache,
    LocalBackup,
    WebDav,
    Cleanup,
}

impl NetworkPage {
    pub(super) fn card(self) -> Card {
        match self {
            Self::Proxy => Card::Network,
            Self::Cache => Card::Storage,
            Self::LocalBackup | Self::WebDav | Self::Cleanup => Card::BackupAndReset,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Proxy => "代理与重试",
            Self::Cache => "缓存管理",
            Self::LocalBackup => "本地备份与恢复",
            Self::WebDav => "WebDAV 备份与恢复",
            Self::Cleanup => "清理与重置",
        }
    }

    fn matches(self, query: &str) -> bool {
        let labels: &[&str] = match self {
            Self::Proxy => {
                return MaintenanceSettings::proxy_matches(query) || "http 代理".contains(query);
            }
            Self::Cache => &[
                USAGE,
                LIMIT,
                "图片内存",
                "页面缓存",
                "网络缓存",
                "清除缓存",
                "刷新缓存",
                "清理缓存",
            ],
            Self::LocalBackup => &[
                ZIP,
                SETTINGS,
                ACCOUNTS,
                "登录信息备份与恢复",
                "设置备份与恢复",
                "ZIP 数据包",
                "导入与导出",
                "导出 ZIP",
                "导入 ZIP",
                "导出 JSON",
                "导入 JSON",
                "复制 JSON",
                "手动输入 JSON",
                "从 JSON 文件导入",
                "导出到 JSON 文件",
                "从剪贴板导入",
            ],
            Self::WebDav if DataSettings::webdav_matches(query) => return true,
            Self::WebDav => &[SYNC, "保存配置", "立即备份至云端", "从云端恢复"],
            Self::Cleanup => &[
                CLEAR_WATCHED,
                "重置设置与数据",
                "重置偏好设置",
                "重置全部数据",
                "已看标记",
                "全部本地数据",
            ],
        };
        contains(labels, query)
    }

    fn summary(self, view: &SettingsView, cx: &Context<SettingsView>) -> String {
        match self {
            Self::Proxy => connection_summary(&view.settings.network),
            Self::Cache => format!(
                "已用 {}",
                crate::maintenance::cache_used(crate::application(cx).catalog().cache_stats())
            ),
            Self::LocalBackup => "ZIP · JSON".into(),
            Self::WebDav => view.webdav_summary(cx),
            Self::Cleanup => "已看区间 · 偏好 · 数据".into(),
        }
    }
}

fn contains(labels: &[&str], query: &str) -> bool {
    labels.iter().any(|label| label.to_lowercase().contains(query))
}

fn connection_summary(network: &NetworkPrefs) -> String {
    let mode = if network.proxy.is_some() {
        "已配置代理"
    } else {
        "默认连接"
    };
    match network.retry_count {
        0 => format!("{mode} · 不重试"),
        count => format!("{mode} · 重试 {count} 次"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Http2,
    PlaybackNetwork,
    Detail(NetworkPage),
    OfflinePath,
}

impl Item {
    const ALL: [Self; 8] = [
        Self::Http2,
        Self::Detail(NetworkPage::Proxy),
        Self::PlaybackNetwork,
        Self::Detail(NetworkPage::Cache),
        Self::OfflinePath,
        Self::Detail(NetworkPage::LocalBackup),
        Self::Detail(NetworkPage::WebDav),
        Self::Detail(NetworkPage::Cleanup),
    ];

    fn location(self) -> (Card, &'static str) {
        match self {
            Self::Http2 => (Card::Network, HTTP2),
            Self::PlaybackNetwork => (Card::Network, "播放网络策略"),
            Self::Detail(page) => (page.card(), page.title()),
            Self::OfflinePath => (Card::Storage, PATH),
        }
    }

    fn matches(self, query: &str) -> bool {
        if query.is_empty() {
            return false;
        }
        match self {
            Self::PlaybackNetwork => {
                contains(&["常规网络", "蜂窝网络", "仅常规", "仅蜂窝", "按网络区分", "自动切换"], query)
            }
            Self::Http2 => contains(&["传输协议", "http2"], query),
            Self::Detail(page) => {
                page.matches(query)
                    || SettingsDetail::NetworkData(page)
                        .entry_title()
                        .to_lowercase()
                        .contains(query)
            }
            Self::OfflinePath => contains(
                &[
                    "本地存储",
                    "缓存路径",
                    "选择目录",
                    "更改目录",
                    "目录操作",
                    "手动输入路径",
                    "恢复默认目录",
                    "打开路径",
                    "复制路径",
                ],
                query,
            ),
        }
    }
}

impl SettingsView {
    pub(super) fn network_data_rows(
        &self,
        query: &str,
        matches: impl Fn(Card, &str) -> bool,
        cx: &Context<Self>,
    ) -> Vec<(Card, Stateful<Div>)> {
        Item::ALL
            .into_iter()
            .filter_map(|item| {
                let (card, title) = item.location();
                if !matches(card, title) && !item.matches(query) {
                    return None;
                }
                let row = match item {
                    Item::Http2 => {
                        let toggle = self.settings_toggle(
                            "network-http2",
                            title,
                            self.settings.network.http2,
                            |settings| &mut settings.network.http2,
                            cx,
                        );
                        SettingRow::new(title, toggle).render(cx)
                    }
                    Item::PlaybackNetwork => {
                        let network = choice(
                            "media-network",
                            title,
                            NetworkProfile::CHOICES.iter().copied(),
                            self.settings.media.network.selected_choice(),
                            |view, value, window, cx| {
                                view.edit_settings(window, cx, |settings| settings.media.network = value)
                            },
                            cx,
                        )
                        .dropdown(SELECT_WIDTH);
                        SettingRow::new(title, network)
                            .help(if cfg!(target_os = "linux") {
                                "按网络区分时，根据 NetworkManager 报告的计量连接自动切换播放预设"
                            } else {
                                "选择播放时使用的画质、音质和编码预设"
                            })
                            .render(cx)
                    }
                    Item::Detail(page) => {
                        let summary = hint(page.summary(self, cx), cx).truncate();
                        div().child(SettingsDetail::NetworkData(page).entry(summary, cx))
                    }
                    Item::OfflinePath => {
                        let (actions, details) = self.cache_path_controls(cx);
                        div().child(SettingRow::new(title, actions).render(cx)).child(details)
                    }
                };
                Some((card, row.id(title)))
            })
            .collect()
    }

    pub(super) fn network_data_detail(&self, page: NetworkPage, cx: &Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap(SECTION_GAP);
        if let Some(message) = self.data_settings.notice(Some(page)) {
            body = body.child(hint(message.to_owned(), cx));
        }
        match page {
            NetworkPage::Proxy => body.child(section(
                "网络请求",
                Some(hint(RESTART, cx).into_any_element()),
                [self.network_controls(cx)],
                cx,
            )),
            NetworkPage::Cache => {
                let (usage, actions) = self.request_cache_usage(cx);
                let (status, controls) = self.request_cache_limit(cx);
                let limit = SettingRow::new(LIMIT, controls)
                    .status(Some(status.into_any_element()))
                    .render(cx);
                body.child(section(
                    USAGE,
                    Some(actions.into_any_element()),
                    usage.into_iter().chain([limit]),
                    cx,
                ))
            }
            NetworkPage::LocalBackup => {
                let json = |format, label: &'static str| {
                    let layout = if self.data_settings.editing_json(format) {
                        RowLayout::Editor
                    } else {
                        RowLayout::Inline
                    };
                    let row = SettingRow::new(label, self.json_backup_controls(format, cx));
                    let row = if format == Format::Settings {
                        row.help("以 JSON 导入或导出应用设置与播放偏好，不含登录凭证")
                            .status(Some("恢复后需重启".into_any_element()))
                    } else {
                        row
                    };
                    row.layout(layout).render(cx).id(label)
                };
                body.child(section(
                    "导入与导出",
                    Some(hint("含登录凭证的备份请妥善保管", cx).into_any_element()),
                    [
                        SettingRow::new(ZIP, self.archive_controls(cx))
                            .help("还包含播放偏好、搜索记录、已发评论记录、本地黑名单和自定义字体，不含离线视频")
                            .status(Some("含设置与登录凭证".into_any_element()))
                            .render(cx)
                            .id(ZIP),
                        json(Format::Settings, SETTINGS),
                        json(Format::Accounts, ACCOUNTS),
                    ],
                    cx,
                ))
            }
            NetworkPage::WebDav => {
                let body = body.child(section("WebDAV 连接", None, [self.webdav_rows(cx)], cx));
                if self.settings.webdav.prefs.address.is_empty() {
                    return body;
                }
                let (status, controls) = self.webdav_sync_controls(cx);
                body.child(section(
                    "备份与恢复",
                    None,
                    [SettingRow::new(SYNC, controls)
                        .status(Some(status.into_any_element()))
                        .render(cx)],
                    cx,
                ))
            }
            NetworkPage::Cleanup => body
                .child(section("播放记录", None, [self.watched_coverage_row(cx)], cx))
                .child(section("重置", None, self.reset_rows(cx), cx)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Section;

    #[test]
    fn network_and_data_has_three_groups_and_each_detail_returns_to_system() {
        let items = Item::ALL.map(Item::location);
        assert_eq!(
            items.map(|(card, _)| card.heading()),
            [
                "网络连接",
                "网络连接",
                "网络连接",
                "缓存与存储",
                "缓存与存储",
                "备份与重置",
                "备份与重置",
                "备份与重置",
            ]
        );
        for item in Item::ALL {
            let (card, title) = item.location();
            assert!(card.visible_in(Section::NetworkData));
            assert!(!card.visible_in(Section::General));
            assert!(!card.visible_in(Section::Playback));
            assert!(!item.matches(""));
            if let Item::Detail(page) = item {
                let detail = SettingsDetail::NetworkData(page);
                assert_eq!(detail.section().category().label(), "系统");
                assert_eq!(detail.section(), Section::NetworkData);
                assert_eq!(detail.title(), title);
            }
        }
    }

    #[test]
    fn searching_inside_a_detail_returns_the_matching_entry() {
        for (query, expected) in [
            ("传输协议", Item::Http2),
            ("网络策略", Item::PlaybackNetwork),
            ("按网络区分", Item::PlaybackNetwork),
            ("重试间隔", Item::Detail(NetworkPage::Proxy)),
            ("HTTP 缓存上限", Item::Detail(NetworkPage::Cache)),
            ("缓存路径", Item::OfflinePath),
            ("登录信息备份与恢复", Item::Detail(NetworkPage::LocalBackup)),
            ("复制 JSON", Item::Detail(NetworkPage::LocalBackup)),
            ("测试连接", Item::Detail(NetworkPage::WebDav)),
            ("保存配置", Item::Detail(NetworkPage::WebDav)),
            ("WebDAV 云备份", Item::Detail(NetworkPage::WebDav)),
            ("仅登录凭证", Item::Detail(NetworkPage::LocalBackup)),
            ("手动同步设置与播放偏好", Item::Detail(NetworkPage::WebDav)),
            ("重置偏好设置", Item::Detail(NetworkPage::Cleanup)),
            ("本地已看区间", Item::Detail(NetworkPage::Cleanup)),
        ] {
            let query = query.to_lowercase();
            let found = Item::ALL
                .into_iter()
                .filter(|item| {
                    let (card, title) = item.location();
                    title.to_lowercase().contains(&query)
                        || card.heading().contains(&query)
                        || card.matches_location(&query)
                        || item.matches(&query)
                })
                .collect::<Vec<_>>();
            assert_eq!(found, [expected], "{query}");
        }
    }

    #[test]
    fn proxy_summary_indicates_saved_behavior_without_showing_the_endpoint() {
        let mut prefs = NetworkPrefs::default();
        assert_eq!(connection_summary(&prefs), "默认连接 · 重试 2 次");
        prefs.proxy = Some("127.0.0.1:7890".parse().unwrap());
        prefs.retry_count = 0;
        assert_eq!(connection_summary(&prefs), "已配置代理 · 不重试");
    }
}

#[cfg(all(test, debug_assertions))]
mod interaction_tests {
    use super::*;
    use crate::SettingsEvent;
    use gpui_kit::{EventEmitter, Modifiers, TestAppContext, TestDispatcher, Window, component::Root, px};
    use std::{cell::Cell, rc::Rc};

    struct Entries;
    impl EventEmitter<SettingsEvent> for Entries {}

    impl Render for Entries {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(500.)).children(Item::ALL.into_iter().filter_map(|item| {
                let Item::Detail(page) = item else { return None };
                Some(SettingsDetail::NetworkData(page).entry(hint("状态摘要", cx), cx))
            }))
        }
    }

    #[test]
    fn clicking_a_summary_opens_its_own_settings_page() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let selected = Rc::new(Cell::new(None));
        let (entries, _events) = app.update(|cx| {
            let entries = cx.new(|_| Entries);
            let current = selected.clone();
            let events = cx.subscribe(&entries, move |_, event: &SettingsEvent, _| {
                if let SettingsEvent::OpenDetail(SettingsDetail::NetworkData(page)) = event {
                    current.set(Some(*page));
                }
            });
            (entries, events)
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(entries, window, cx));
        cx.run_until_parked();
        for item in Item::ALL {
            let Item::Detail(page) = item else { continue };
            let mut point = cx
                .debug_bounds(SettingsDetail::NetworkData(page).entry_title())
                .unwrap()
                .center();
            point.x = px(430.);
            cx.simulate_click(point, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(selected.take(), Some(page));
        }
    }
}
