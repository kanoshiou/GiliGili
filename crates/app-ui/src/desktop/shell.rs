use app_core::accounts::{Identity, Purpose};
use gpui_kit::{App, Global, Subscription, Task};
use platform::desktop::{TrayCommand, TrayContent, TrayItem};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use ui_core::{actions::OpenSettings, navigation::SettingsSection as Section};

use ui_core::accounts::AccountChanges;
use crate::{
    CurrentSettings,
    account_view::{SavedAccounts},
    media_session::{self, MenuAction, MenuItemState, Playback},
    navigation::{Destination, Library, MineTab, Page},
};

use super::Desktop;

pub(super) const GUEST_RECOMMENDATIONS: &str = "使用游客模式推荐与搜索";

#[derive(Clone, PartialEq, Eq, gpui_kit::Action)]
#[action(no_json)]
pub(crate) enum ShellAction {
    Go(Destination),
    Library(Library),
    RecommendAnonymous,
    Player(u64, MenuAction),
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct AccountsMenu {
    pub main: Option<String>,
    pub guest: Option<bool>,
}

struct Shell {
    accounts: AccountsMenu,
    restore_recommendations: Option<Identity>,
    _subscriptions: Vec<Subscription>,
    _media: Task<()>,
}

impl Global for Shell {}

pub(crate) fn init(accounts: Option<&SavedAccounts>, cx: &mut App) {
    let changes = media_session::menu_changes(cx);
    let subscriptions = vec![
        cx.observe_global::<AccountChanges>(|cx| {
            let accounts = read_accounts(cx);
            if accounts != cx.global::<Shell>().accounts {
                cx.global_mut::<Shell>().accounts = accounts;
                update(cx);
            }
        }),
        cx.observe_global::<CurrentSettings>(|cx| {
            #[cfg(target_os = "macos")]
            super::app_menu::refresh(cx);
            #[cfg(not(target_os = "macos"))]
            let _ = cx;
        }),
    ];
    let media = cx.spawn(async move |cx| {
        while changes.recv().await.is_ok() {
            cx.update(update);
        }
    });
    cx.set_global(Shell {
        accounts: accounts_menu(accounts),
        restore_recommendations: None,
        _subscriptions: subscriptions,
        _media: media,
    });
    cx.on_action(|action: &ShellAction, cx| {
        let action = action.clone();
        cx.defer(move |cx| dispatch(action, cx));
    });
    #[cfg(target_os = "macos")]
    cx.on_action(|action: &OpenSettings, cx| {
        let action = *action;
        cx.defer(move |cx| open_settings(action, cx));
    });
}

fn read_accounts(cx: &App) -> AccountsMenu {
    let saved = crate::application(cx)
        .accounts()
        .and_then(|store| SavedAccounts::read(store.as_ref()));
    accounts_menu(saved.as_ref().ok())
}

fn accounts_menu(saved: Option<&SavedAccounts>) -> AccountsMenu {
    saved.map_or_else(AccountsMenu::default, |accounts| AccountsMenu {
        main: Some(accounts.label(accounts.selected(Purpose::Main))),
        guest: Some(accounts.selected(Purpose::Recommendations) == Identity::Guest),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn accounts(cx: &App) -> AccountsMenu {
    cx.global::<Shell>().accounts.clone()
}

fn update(cx: &mut App) {
    Desktop::refresh_tray(cx);
    #[cfg(target_os = "macos")]
    super::app_menu::refresh(cx);
}

pub(super) fn dispatch(action: ShellAction, cx: &mut App) {
    match action {
        ShellAction::Player(id, action) => media_session::run_menu_action(id, action, cx),
        ShellAction::RecommendAnonymous => toggle_recommendations(cx),
        ShellAction::Go(destination) => Desktop::present(cx, move |view, window, cx| {
            view.navigate(destination, window, cx);
        }),
        ShellAction::Library(page) => Desktop::present(cx, move |view, window, cx| {
            view.open_page(Page::Mine(MineTab::Library(page)), window, cx);
        }),
    }
}

fn open_settings(action: OpenSettings, cx: &mut App) {
    Desktop::present(cx, move |view, window, cx| {
        view.open_settings(action, window, cx);
    });
}

fn toggle_recommendations(cx: &mut App) {
    let result = (|| {
        let store = crate::application(cx).accounts()?;
        let accounts = SavedAccounts::read(store.as_ref())?;
        let previous = accounts.selected(Purpose::Recommendations);
        let next = match previous {
            Identity::Guest => cx.global::<Shell>().restore_recommendations.filter(|identity| {
                matches!(identity, Identity::Saved(uid) if accounts.accounts.iter().any(|account| account.mid == *uid))
            }),
            Identity::Saved(_) => Some(Identity::Guest),
        };
        let Some(next) = next else {
            return Ok(false);
        };
        AccountChanges::switch(store.as_ref(), Some(Purpose::Recommendations), next, cx)?;
        cx.global_mut::<Shell>().restore_recommendations =
            (previous != Identity::Guest).then_some(previous);
        Ok::<_, String>(true)
    })();
    match result {
        Ok(true) => {}
        Ok(false) => open_settings(OpenSettings::Section(Section::Accounts), cx),
        Err(error) => {
            eprintln!("无法切换推荐与搜索账号：{error}");
            open_settings(OpenSettings::Section(Section::Accounts), cx);
        }
    }
}

fn item(label: impl Into<String>, action: ShellAction, checked: Option<bool>) -> TrayItem<ShellAction> {
    TrayItem::Item {
        label: label.into(),
        command: TrayCommand::Run(action),
        checked,
    }
}

fn tray_title(title: &str, columns: usize) -> std::borrow::Cow<'_, str> {
    const ELLIPSIS: &str = "…";

    let mut width = 0;
    let mut end = 0;
    for (index, cluster) in title.grapheme_indices(true) {
        width += cluster.width();
        if width > columns {
            return format!("{}{ELLIPSIS}", &title[..end]).into();
        }
        if width + ELLIPSIS.width() <= columns {
            end = index + cluster.len();
        }
    }
    title.into()
}

fn tray_playback_label(status: &str, title: &str) -> String {
    if cfg!(windows) {
        const TITLE_COLUMNS: usize = 32;
        tray_title(title, TITLE_COLUMNS).into_owned()
    } else {
        format!("{status} · {}", tray_title(title, 36))
    }
}

pub(super) fn tray_content(frontmost: bool, cx: &App) -> TrayContent<ShellAction> {
    let mut items = Vec::new();
    let mut tooltip = None;
    if let Some(playback) = media_session::menu_playback(cx) {
        let (status, toggle) = match playback.playback {
            Playback::Playing => ("正在播放", "暂停播放"),
            Playback::Paused => ("已暂停", "继续播放"),
            Playback::Ended => ("播放已结束", "重新播放"),
        };
        let title = playback.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = tray_playback_label(status, &title);
        if !label.is_empty() {
            items.push(TrayItem::Status(label));
        }
        items.extend([
            item(toggle, ShellAction::Player(playback.id, MenuAction::PlayPause), None),
            item(
                "静音",
                ShellAction::Player(playback.id, MenuAction::Mute),
                Some(playback.controls.muted),
            ),
        ]);
        tooltip = (!title.is_empty()).then_some(title);
        if let MenuItemState::Toggle(in_pip) = playback.controls.item(MenuAction::PictureInPicture) {
            items.push(item(
                if in_pip {
                    "退出画中画"
                } else {
                    "开启画中画"
                },
                ShellAction::Player(playback.id, MenuAction::PictureInPicture),
                Some(in_pip),
            ));
        }
        items.push(TrayItem::Separator);
    }
    let (label, command) = if frontmost {
        ("隐藏窗口", TrayCommand::HideWindow)
    } else {
        ("显示 GiliGili", TrayCommand::ShowWindow)
    };
    items.extend([
        TrayItem::Item { label: label.into(), command, checked: None },
        TrayItem::Submenu {
            label: "快速前往".into(),
            items: vec![
                item("首页", ShellAction::Go(Destination::Home), None),
                item("动态", ShellAction::Go(Destination::Dynamics), None),
                item("直播", ShellAction::Go(Destination::Live), None),
                item("稍后再看", ShellAction::Library(Library::WatchLater), None),
                item("离线缓存", ShellAction::Library(Library::Offline), None),
            ],
        },
    ]);
    if let Some(guest) = cx.global::<Shell>().accounts.guest {
        items.push(TrayItem::Separator);
        items.push(item(GUEST_RECOMMENDATIONS, ShellAction::RecommendAnonymous, Some(guest)));
    }
    items.extend([
        TrayItem::Separator,
        TrayItem::Item {
            label: "退出 GiliGili".into(),
            command: TrayCommand::Quit,
            checked: None,
        },
    ]);
    TrayContent { items, tooltip }
}

#[cfg(test)]
mod tests {
    use super::tray_title;

    #[test]
    fn tray_titles_fit_by_display_width_without_splitting_graphemes() {
        let cjk = "片".repeat(18);
        assert_eq!(tray_title(&cjk, 36), cjk);
        assert_eq!(tray_title(&format!("{cjk}段"), 36), format!("{}…", "片".repeat(17)));

        let mixed = format!("{}abc", "片".repeat(16));
        assert_eq!(tray_title(&format!("{mixed}é"), 36), format!("{mixed}é"));
        assert_eq!(tray_title(&format!("{mixed}👩‍🚀"), 36), format!("{mixed}…"));
        assert_eq!(tray_title(&"a".repeat(37), 36), format!("{}…", "a".repeat(35)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_tray_playback_label_uses_all_columns_for_the_title() {
        use super::tray_playback_label;

        let short_title = "最后再拍一次【九肥一瘦】";
        assert_eq!(tray_playback_label("正在播放", short_title), short_title);
        assert_eq!(
            tray_playback_label("已暂停", &"片".repeat(17)),
            format!("{}…", "片".repeat(15))
        );
    }
}
