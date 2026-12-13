mod hints;
pub use hints::{FixedHints, HintMode, ShortcutHints, hint_cap};

use gpui_kit::{App, Div, Font, Keystroke, OperatingSystem, component::ActiveTheme, div, prelude::*, rems};

use super::settings::hint;

pub type Keycaps = Vec<Vec<String>>;

pub fn keycaps(keys: &[&str], os: OperatingSystem) -> Keycaps {
    keys.iter().map(|key| sequence_caps(key, os)).collect()
}

pub fn shortcut_keycaps(keys: &[&str], os: OperatingSystem) -> Keycaps {
    range_caps(keys, os).map_or_else(|| keycaps(keys, os), |range| vec![range])
}

pub fn sequence_caps(key: &str, os: OperatingSystem) -> Vec<String> {
    if key == "shift-/" {
        return vec!["?".into()];
    }
    key.split_whitespace()
        .flat_map(|key| {
            let Ok(stroke) = Keystroke::parse_with_os(key, os) else {
                return vec![key.to_owned()];
            };
            let mac = os == OperatingSystem::Mac;
            let modifiers = stroke.modifiers;
            let platform = match os {
                OperatingSystem::Mac => "⌘",
                OperatingSystem::Windows => "Win",
                _ => "Super",
            };
            [
                (modifiers.control, if mac { "⌃" } else { "Ctrl" }),
                (modifiers.alt, if mac { "⌥" } else { "Alt" }),
                (modifiers.platform, platform),
                (modifiers.shift, if mac { "⇧" } else { "Shift" }),
                (modifiers.function, "Fn"),
            ]
            .into_iter()
            .filter(|&(enabled, _)| enabled)
            .map(|(_, label)| label.to_owned())
            .chain([key_name(&stroke.key, mac)])
            .collect()
        })
        .collect()
}

pub fn key_name(key: &str, mac: bool) -> String {
    match key {
        "enter" => if mac { "↩" } else { "Enter" }.into(),
        "tab" => if mac { "⇥" } else { "Tab" }.into(),
        "escape" => if mac { "⎋" } else { "Esc" }.into(),
        "backspace" => if mac { "⌫" } else { "Backspace" }.into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        key => {
            let mut chars = key.chars();
            let Some(first) = chars.next() else {
                return String::new();
            };
            first.to_uppercase().chain(chars).collect()
        }
    }
}

pub fn range_caps(keys: &[&str], os: OperatingSystem) -> Option<Vec<String>> {
    let mut strokes = keys.iter().map(|key| Keystroke::parse_with_os(key, os).ok());
    let first = strokes.next()??;
    let start = first.key.parse::<u8>().ok()?;
    let mut end = start;
    for stroke in strokes {
        let stroke = stroke?;
        let digit = stroke.key.parse::<u8>().ok()?;
        if digit > 9 || digit != end.checked_add(1)? || stroke.modifiers != first.modifiers {
            return None;
        }
        end = digit;
    }
    if end == start {
        return None;
    }
    let mut caps = sequence_caps(keys[0], os);
    *caps.last_mut()? = format!("{start}–{end}");
    Some(caps)
}

pub fn caps_text(caps: &Keycaps) -> String {
    if caps.is_empty() {
        "未绑定".into()
    } else {
        caps.iter().map(|keys| keys.join(" ")).collect::<Vec<_>>().join(" / ")
    }
}

pub fn render_caps(caps: &Keycaps, cx: &App) -> Div {
    let theme = cx.theme();
    if caps.is_empty() {
        return hint("未绑定", cx);
    }
    let alpha = super::Palette::wallpaper(cx).map_or(1., |palette| palette.interface_alpha());
    let system_font = Font::default().family;
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x_1()
        .gap_y_1()
        .children(caps.iter().enumerate().map(|(index, keys)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .when(index > 0, |row| row.child(hint("/", cx)))
                .children(keys.iter().map(|key| {
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_w(rems(24. / 14.))
                        .h(rems(22. / 14.))
                        .px_1()
                        .whitespace_nowrap()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.foreground.alpha(0.10 * alpha))
                        .bg(theme.foreground.alpha(0.045 * alpha))
                        .text_color(theme.foreground)
                        .font_family(if matches!(key.as_str(), "⌃" | "⌥" | "⌘" | "⇧") {
                            system_font.clone()
                        } else {
                            theme.mono_font_family.clone()
                        })
                        .text_size(rems(11. / 14.))
                        .child(key.clone())
                }))
        }))
}
