use std::num::NonZeroU64;

use app_core::{links::SpaceLink, messages::ShareCard};
use gpui_kit::actions;

use crate::navigation::{PrimaryNavigationPosition, SettingsSection};
#[cfg(target_os = "macos")]
use crate::preferences::AppearanceMode;

actions!(
    giligili,
    [
        Back,
        Forward,
        Dismiss,
        Search,
        FocusSettingsSearch,
        ShowOffline,
        RefreshPage,
        OpenCommandPalette,
        ShortcutHelp,
        NewWindow,
        ToggleSidebar,
        ToggleSidebarVisibility
    ]
);

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct NavigatePrimary(pub PrimaryNavigationPosition);

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct OpenSpace(pub SpaceLink);

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct OpenContentLink(pub url::Url);

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct ShareMessage(pub ShareCard);

#[derive(gpui_kit::Action, Clone, PartialEq)]
#[action(no_json)]
pub struct MessageUser(pub NonZeroU64, pub String);

#[derive(gpui_kit::Action, Clone, Copy, PartialEq, Eq)]
#[action(no_json)]
pub enum OpenSettings {
    Page,
    Section(SettingsSection),
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq, gpui_kit::Action)]
#[action(no_json)]
pub enum Command {
    ShowMain,
    Hide,
    HideOthers,
    ShowAll,
    OpenLink,
    OpenFile,
    CloseWindow,
    Minimize,
    Zoom,
    Fullscreen,
    Pin,
    Appearance(AppearanceMode),
    CheckUpdates,
    ErrorLog,
    Repository,
}

#[derive(Clone, Copy, PartialEq, Eq, gpui_kit::Action)]
#[action(no_json)]
pub enum MenuAction {
    PlayPause,
    Mute,
    PictureInPicture,
    #[cfg(target_os = "macos")]
    Danmaku,
    #[cfg(target_os = "macos")]
    Captions,
    #[cfg(target_os = "macos")]
    Rate(u16),
    #[cfg(target_os = "macos")]
    Pin,
    #[cfg(target_os = "macos")]
    Theater,
    #[cfg(target_os = "macos")]
    Repeat,
    #[cfg(target_os = "macos")]
    Screenshot,
    #[cfg(target_os = "macos")]
    Rotate,
    #[cfg(target_os = "macos")]
    CopyTimeLink,
    #[cfg(target_os = "macos")]
    Stats,
}

pub struct SearchText(pub String);
