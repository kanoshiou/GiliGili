use std::collections::BTreeMap;

use gpui_kit::{App, Div, Font, FontWeight, Keystroke, Modifiers, OperatingSystem, SharedString, component::ActiveTheme, div, prelude::*, px};
use ui_core::shortcuts::{Shortcut, ShortcutBindings, ShortcutSpec};

use super::{key_name, sequence_caps};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintMode {
    Held(Modifiers),
    All,
}

impl HintMode {
    pub fn label(self, key: &str, os: OperatingSystem) -> Option<String> {
        let stroke = Keystroke::parse_with_os(key, os).ok()?;
        if let Self::Held(held) = self && held != stroke.modifiers {
            return None;
        }
        let name = match stroke.key.as_str() {
            "space" => "␣".to_owned(),
            "enter" => "↩".to_owned(),
            _ => key_name(&stroke.key, os == OperatingSystem::Mac),
        };
        if self == Self::All && stroke.modifiers.modified() {
            return Some(sequence_caps(key, os).join(if os == OperatingSystem::Mac { "" } else { "+" }));
        }
        Some(name)
    }
}

#[derive(Default)]
pub struct ShortcutHints(BTreeMap<Shortcut, SharedString>);

impl ShortcutHints {
    pub fn resolve(
        mode: HintMode,
        specs: impl Iterator<Item = ShortcutSpec>,
        bindings: &ShortcutBindings,
        os: OperatingSystem,
        available: impl Fn(Shortcut) -> bool,
    ) -> Self {
        Self(specs.filter_map(|(action, _, defaults)| {
            let label = bindings.keys(action, defaults).find_map(|key| mode.label(key, os))?;
            available(action).then(|| (action, label.into()))
        }).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn primary(&self, position: ui_core::navigation::PrimaryNavigationPosition) -> Option<SharedString> {
        self.0.iter().find(|(action, _)| action.primary_position() == Some(position)).map(|(_, key)| key.clone())
    }

    pub fn get(&self, action: Shortcut) -> Option<SharedString> {
        self.0.get(&action).cloned()
    }
}

pub fn hint_cap(label: SharedString, scale: f32, cx: &App) -> Div {
    let theme = cx.theme();
    let length = label.chars().count();
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(16. * scale))
        .h(px(16. * scale))
        .px(px(2. * scale))
        .border_1()
        .border_color(theme.foreground.alpha(0.24))
        .rounded(px(4. * scale))
        .bg(theme.background)
        .text_color(theme.foreground)
        .font_family(Font::default().family)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(if length > 1 { 10. } else { 11. } * scale))
        .line_height(px(14. * scale))
        .whitespace_nowrap()
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_core::shortcuts::{application_shortcuts, player_shortcuts};

    #[test]
    fn modifiers_match_exactly_and_help_keeps_the_whole_chord() {
        let os = OperatingSystem::Mac;
        let mode = HintMode::Held(Modifiers { platform: true, ..Default::default() });
        assert_eq!(mode.label("secondary-f", os).as_deref(), Some("F"));
        assert_eq!(mode.label("shift-secondary-f", os), None);
        assert_eq!(mode.label("f", os), None);
        assert_eq!(HintMode::All.label("secondary-f", os).as_deref(), Some("⌘F"));
        assert_eq!(HintMode::All.label("space", os).as_deref(), Some("␣"));
        assert_eq!(HintMode::All.label("f", os).as_deref(), Some("F"));
        let ctrl = HintMode::Held(Modifiers { control: true, ..Default::default() });
        assert_eq!(ctrl.label("secondary-f", OperatingSystem::Windows).as_deref(), Some("F"));
    }

    #[test]
    fn hints_follow_effective_bindings_and_availability() {
        let mut bindings = ShortcutBindings::default();
        bindings.assign(Shortcut::Like, "shift-j".into());
        bindings.unbind(Shortcut::Coin);
        let hints = ShortcutHints::resolve(HintMode::All, player_shortcuts().chain(application_shortcuts()), &bindings, OperatingSystem::Mac, |action| action != Shortcut::Back);
        assert_eq!(hints.get(Shortcut::Like).as_deref(), Some("⇧J"));
        assert_eq!(hints.get(Shortcut::Coin), None);
        assert_eq!(hints.get(Shortcut::Back), None);
        assert_eq!(hints.get(Shortcut::Favorite).as_deref(), Some("E"));
    }
}
