use std::borrow::Cow;

use gpui_kit::{
    App, AssetSource, Result, SharedString,
    assets::IconName,
    component::{Icon, set_icon_resolver},
};

const SIDEBAR_PREFIX: &str = "sidebar/";
pub const RATING_STAR: &str = "rating-star.svg";
pub const RATING_SPARKLE: &str = "rating-sparkle.svg";
pub const APP_LOGO: &str = "giligili-logo.svg";

gpui_kit::assets::icon_assets!(
    AdditionalIcons,
    [
        ArrowUpDown,
        Circle,
        Hash,
        ImageDown,
        Link2,
        Lock,
        LockOpen,
        Maximize2,
        Medal,
        MessageCircle,
        Pin,
        PinOff,
        Repeat2,
        RotateCcw
    ]
);

macro_rules! icons {
    ($($name:literal => $asset:literal),+ $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $(($name, include_bytes!(concat!("../../assets/iconoir/", $asset, ".svg"))),)+
        ];
    };
}

icons! {
    "a-large-small" => "text-size",
    "activity" => "activity",
    "antenna" => "antenna-signal",
    "arrow-down" => "arrow-down",
    "arrow-left" => "arrow-left",
    "arrow-right" => "arrow-right",
    "arrow-up" => "arrow-up",
    "asterisk" => "asterisk",
    "at-sign" => "at-sign",
    "ban" => "prohibition",
    "battery" => "battery-empty",
    "battery-charging" => "battery-charging",
    "battery-full" => "battery-full",
    "battery-low" => "battery-25",
    "battery-medium" => "battery-50",
    "battery-warning" => "battery-warning",
    "bell" => "bell",
    "book-open" => "open-book",
    "bookmark" => "bookmark",
    "bot" => "info-circle",
    "building-2" => "building",
    "calendar" => "calendar",
    "camera" => "camera",
    "captions" => "chat-lines",
    "case-sensitive" => "text",
    "chart-pie" => "stats-report",
    "chat-lines" => "chat-lines",
    "chat-lines-off" => "chat-lines-off",
    "check" => "check",
    "check-circle" => "check-circle",
    "chevron-down" => "nav-arrow-down",
    "chevron-left" => "nav-arrow-left",
    "chevron-right" => "nav-arrow-right",
    "chevron-up" => "nav-arrow-up",
    "chevrons-up-down" => "expand",
    "circle-alert" => "warning-circle",
    "circle-check" => "check-circle",
    "circle-help" => "help-circle",
    "circle-play" => "play",
    "circle-user" => "user-circle",
    "circle-x" => "xmark-circle",
    "clapperboard" => "cinema-old",
    "clock" => "clock",
    "close" => "xmark",
    "closed-captions-tag" => "closed-captions-tag",
    "coins" => "coins",
    "coins-solid" => "coins-solid",
    "collapse" => "collapse",
    "copy" => "copy",
    "cpu" => "cpu",
    "dash" => "minus",
    "delete" => "erase",
    "download" => "download",
    "ellipsis" => "more-horiz",
    "ellipsis-vertical" => "more-vert",
    "emoji-satisfied" => "emoji-satisfied",
    "expand" => "expand",
    "external-link" => "open-new-window",
    "eye" => "eye",
    "eye-off" => "eye-closed",
    "file" => "page",
    "file-text" => "page-edit",
    "flag" => "white-flag",
    "flash" => "flash",
    "folder" => "folder",
    "folder-closed" => "folder",
    "folder-open" => "folder",
    "frame" => "frame",
    "gallery-vertical-end" => "view-structure-down",
    "github" => "github",
    "globe" => "globe",
    "hard-drive" => "hard-drive",
    "heart" => "heart",
    "heart-off" => "heart",
    "home-simple" => "home-simple",
    "house" => "home-simple",
    "image" => "media-image",
    "inbox" => "mail-in",
    "info" => "info-circle",
    "info-circle" => "info-circle",
    "inspector" => "developer",
    "key-command" => "key-command",
    "layout-dashboard" => "view-grid",
    "list-video" => "playlist-play",
    "loader" => "refresh",
    "loader-circle" => "refresh",
    "log-in" => "log-in",
    "map" => "map",
    "maximize" => "expand",
    "media-video" => "media-video",
    "memory-stick" => "cpu-warning",
    "menu" => "menu",
    "menu-scale" => "menu-scale",
    "message-square" => "chat-lines",
    "messages-square" => "chat-bubble",
    "mic" => "microphone",
    "minimize" => "collapse",
    "minus" => "minus",
    "moon" => "half-moon",
    "more-horiz" => "more-horiz",
    "nav-arrow-down" => "nav-arrow-down",
    "network" => "network-right",
    "palette" => "palette",
    "panel-bottom" => "view-structure-down",
    "panel-bottom-open" => "view-structure-down",
    "panel-left" => "layout-left",
    "panel-left-close" => "layout-left",
    "panel-left-open" => "layout-left",
    "panel-right" => "layout-right",
    "panel-right-close" => "layout-right",
    "panel-right-open" => "layout-right",
    "pause" => "pause-solid",
    "pencil" => "edit-pencil",
    "picture-in-picture" => "frame",
    "play" => "play-solid",
    "play-outline" => "play",
    "plus" => "plus",
    "radio" => "tv",
    "redo" => "redo-action",
    "redo-2" => "redo-action",
    "refresh" => "refresh",
    "refresh-cw" => "refresh",
    "repeat" => "repeat",
    "replace" => "switch-off",
    "resize-corner" => "expand",
    "rotate-cw" => "refresh",
    "search" => "search",
    "send" => "send-diagonal",
    "settings" => "settings",
    "settings-2" => "settings",
    "share-android" => "share-android",
    "share-ios" => "share-ios",
    "shield" => "shield",
    "skip-next" => "skip-next",
    "skip-prev" => "skip-prev",
    "sliders-horizontal" => "filter-list",
    "sort-ascending" => "sort-up",
    "sort-descending" => "sort-down",
    "sound-high" => "sound-high",
    "sound-off" => "sound-off",
    "square" => "square",
    "square-check-big" => "check-square",
    "square-pen" => "edit-pencil",
    "square-terminal" => "terminal",
    "star" => "star",
    "star-fill" => "star-solid",
    "star-off" => "star",
    "step-back" => "skip-prev",
    "step-forward" => "skip-next",
    "subtitles" => "chat-lines",
    "sun" => "sun-light",
    "thumbs-down" => "thumbs-down",
    "thumbs-up" => "thumbs-up",
    "thumbs-up-solid" => "thumbs-up-solid",
    "trash" => "trash",
    "triangle-alert" => "warning-triangle",
    "tv" => "tv",
    "undo" => "undo-action",
    "undo-2" => "undo-action",
    "user" => "user",
    "user-circle" => "user-circle",
    "users" => "group",
    "video-camera" => "video-camera",
    "volume-2" => "sound-high",
    "volume-x" => "sound-off",
    "warning-circle" => "warning-circle",
    "window-close" => "xmark",
    "window-maximize" => "square",
    "window-minimize" => "minus",
    "window-restore" => "copy",
    "x" => "xmark",
    "xmark" => "xmark",
}

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let asset: Option<&'static [u8]> = match path {
            APP_LOGO => Some(include_bytes!("../../../../logo.svg")),
            RATING_STAR => Some(include_bytes!("../../assets/rating-star.svg")),
            RATING_SPARKLE => Some(include_bytes!("../../assets/rating-sparkle.svg")),
            _ => None,
        };
        if let Some(bytes) = asset {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(name) = path
            .strip_prefix(SIDEBAR_PREFIX)
            .and_then(|path| path.strip_prefix("icons/"))
        {
            let Some(bytes) = icon(name) else {
                return Ok(None);
            };
            let svg = std::str::from_utf8(bytes)?;
            return Ok(Some(Cow::Owned(
                svg.replace(r#"stroke-width="1.5""#, r#"stroke-width="2""#).into_bytes(),
            )));
        }
        if let Some(name) = path.strip_prefix("iconoir/").or_else(|| path.strip_prefix("icons/")) {
            if name == "LICENSE" {
                return Ok(Some(Cow::Borrowed(include_bytes!("../../assets/iconoir/LICENSE"))));
            }
            if let Some(bytes) = icon(name) {
                return Ok(Some(Cow::Borrowed(bytes)));
            }
        }
        AdditionalIcons.load(path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        if prefix.starts_with("iconoir") {
            return Ok(ICONS
                .iter()
                .map(|(name, _)| format!("iconoir/{name}.svg"))
                .filter(|name| name.starts_with(prefix))
                .map(Into::into)
                .collect());
        }
        Ok(Vec::new())
    }
}

pub fn sidebar_icon(name: IconName) -> Icon {
    Icon::default().path(format!("{SIDEBAR_PREFIX}{}", name.path()))
}

pub fn sidebar_icon_asset(name: &str) -> Icon {
    Icon::default().path(format!("{SIDEBAR_PREFIX}icons/{name}.svg"))
}

fn icon(name: &str) -> Option<&'static [u8]> {
    let name = name.strip_suffix(".svg")?;
    let index = ICONS.binary_search_by_key(&name, |(name, _)| *name).ok()?;
    Some(ICONS[index].1)
}

pub fn install(cx: &mut App) {
    set_icon_resolver(cx, |path, _| {
        let name = path.strip_prefix("icons/")?;
        icon(name)?;
        Some(format!("iconoir/{name}").into())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_every_embedded_icon() {
        assert!(ICONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for &(name, bytes) in ICONS {
            let path = format!("iconoir/{name}.svg");
            assert_eq!(Icons.load(&path).unwrap().as_deref(), Some(bytes), "{path}");
        }
    }

    #[test]
    fn primary_navigation_icons_use_distinct_bold_sidebar_assets() {
        use ui_core::navigation::Destination;

        for (destination, svg) in [
            (Destination::Home, include_str!("../../assets/iconoir/home-simple.svg")),
            (Destination::Dynamics, include_str!("../../assets/iconoir/activity.svg")),
            (Destination::Live, include_str!("../../assets/iconoir/antenna-signal.svg")),
            (Destination::Anime, include_str!("../../assets/iconoir/tv.svg")),
            (Destination::Film, include_str!("../../assets/iconoir/cinema-old.svg")),
        ] {
            let path = format!("{SIDEBAR_PREFIX}{}", destination.icon().path());
            let expected = svg.replace(r#"stroke-width="1.5""#, r#"stroke-width="2""#);
            assert_eq!(Icons.load(&path).unwrap().as_deref(), Some(expected.as_bytes()),);
        }
    }
}
