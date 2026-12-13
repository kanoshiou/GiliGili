use std::{collections::BTreeMap, rc::Rc};

use gpui_kit::{
    App, Div, Font, FontWeight, Keystroke, Modifiers, OperatingSystem, SharedString,
    component::ActiveTheme, div, prelude::*, px,
};
use ui_core::shortcuts::{FIXED, FixedAction, Shortcut, ShortcutBindings, ShortcutSpec};

use super::{key_name, sequence_caps};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintMode {
    Held(Modifiers),
    All,
}

impl HintMode {
    pub fn label(self, key: &str, os: OperatingSystem) -> Option<String> {
        let stroke = Keystroke::parse_with_os(key, os).ok()?;
        if let Self::Held(held) = self
            && held != stroke.modifiers
        {
            return None;
        }
        let name = match stroke.key.as_str() {
            "space" => "␣".to_owned(),
            "enter" => "↩".to_owned(),
            "backspace" => "⌫".to_owned(),
            "delete" => "⌦".to_owned(),
            "pageup" => "⇞".to_owned(),
            "pagedown" => "⇟".to_owned(),
            "home" => "↖".to_owned(),
            "end" => "↘".to_owned(),
            "insert" => "Ins".to_owned(),
            _ => key_name(&stroke.key, os == OperatingSystem::Mac),
        };
        if self == Self::All && stroke.modifiers.modified() {
            let mut caps = sequence_caps(key, os);
            if caps.len() > 1 {
                caps.pop();
                caps.push(name);
            }
            return Some(caps.join(if os == OperatingSystem::Mac { "" } else { "+" }));
        }
        Some(name)
    }
}

#[derive(Clone, Default)]
pub struct FixedHints(Rc<[(FixedAction, Vec<SharedString>)]>);

impl FixedHints {
    pub fn resolve(
        mode: HintMode,
        bindings: &ShortcutBindings,
        os: OperatingSystem,
        available: impl Fn(FixedAction) -> bool,
    ) -> Self {
        Self(
            FIXED
                .iter()
                .filter(|fixed| available(fixed.action))
                .filter_map(|fixed| {
                    let labels: Vec<_> = bindings
                        .fixed_keys(fixed)
                        .filter_map(|key| mode.label(key, os).map(SharedString::from))
                        .collect();
                    (!labels.is_empty()).then_some((fixed.action, labels))
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn keys(&self, action: FixedAction) -> &[SharedString] {
        self.0
            .iter()
            .find(|(id, _)| *id == action)
            .map_or(&[], |(_, keys)| keys.as_slice())
    }

    pub fn cap(&self, action: FixedAction, cx: &App) -> Option<Div> {
        self.keys(action).first().map(|key| hint_cap(key.clone(), 1., cx))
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
        Self(
            specs
                .filter_map(|(action, _, defaults)| {
                    let label = bindings.keys(action, defaults).find_map(|key| mode.label(key, os))?;
                    available(action).then(|| (action, label.into()))
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn icon(
        &self,
        action: Shortcut,
        icon: impl IntoElement,
        size: f32,
        cx: &App,
    ) -> gpui_kit::AnyElement {
        match self.get(action) {
            Some(key) => div()
                .size(px(size))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(hint_cap(key, 1., cx))
                .into_any_element(),
            None => icon.into_any_element(),
        }
    }

    pub fn beside(&self, action: Shortcut, control: impl IntoElement, cx: &App) -> gpui_kit::AnyElement {
        match self.get(action) {
            Some(key) => div()
                .relative()
                .flex_none()
                .child(control)
                .child(
                    div()
                        .absolute()
                        .right(px(-5.))
                        .top(px(-6.))
                        .child(hint_cap(key, 0.9, cx)),
                )
                .into_any_element(),
            None => control.into_any_element(),
        }
    }

    pub fn primary(
        &self,
        position: ui_core::navigation::PrimaryNavigationPosition,
    ) -> Option<SharedString> {
        self.0
            .iter()
            .find(|(action, _)| action.primary_position() == Some(position))
            .map(|(_, key)| key.clone())
    }

    pub fn get(&self, action: Shortcut) -> Option<SharedString> {
        self.0.get(&action).cloned()
    }
}

pub fn hint_cap(label: SharedString, scale: f32, cx: &App) -> Div {
    let theme = cx.theme();
    let length = label.chars().count();
    let stacked = label.rsplit_once('+').filter(|(_, key)| length > 3 && !key.is_empty());
    let cap = div()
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
        .whitespace_nowrap();
    if let Some((modifiers, key)) = stacked {
        cap.flex_col()
            .h(px(22. * scale))
            .line_height(px(10. * scale))
            .child(div().text_size(px(8. * scale)).child(modifiers.to_owned()))
            .child(div().text_size(px(10. * scale)).child(key.to_owned()))
    } else {
        let font_size = match length {
            0 | 1 => 11.,
            2 => 10.,
            _ => 9.,
        };
        cap.text_size(px(font_size * scale))
            .line_height(px(14. * scale))
            .child(label)
    }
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
        assert_eq!(
            HintMode::All.label("secondary-f", OperatingSystem::Windows).as_deref(),
            Some("Ctrl+F")
        );
        assert_eq!(HintMode::All.label("shift-enter", os).as_deref(), Some("⇧↩"));
    }

    #[test]
    fn list_hints_keep_alternatives_and_follow_overrides() {
        use ui_core::shortcuts::{MovePlayerPane, SidebarCommand, SidebarSection};

        let mut bindings = ShortcutBindings::default();
        let comments = FixedAction::Pane(MovePlayerPane::Down);
        let related = FixedAction::Sidebar(SidebarCommand::JumpTo(SidebarSection::Recommendations));
        let ctrl = HintMode::Held(Modifiers { control: true, ..Default::default() });
        let resolve = |bindings: &ShortcutBindings, target| {
            FixedHints::resolve(ctrl, bindings, OperatingSystem::Mac, |action| action == target)
        };
        let hints = resolve(&bindings, comments);
        assert_eq!(hints.keys(comments), &["↓", "J"]);
        assert!(hints.keys(related).is_empty());
        bindings.assign(Shortcut::Search, "ctrl-j".into());
        let hints = resolve(&bindings, related);
        assert_eq!(hints.keys(related), &["↓"]);
        assert!(hints.keys(comments).is_empty());
    }

    #[test]
    fn reply_and_enqueue_hints_share_a_key_only_in_their_own_contexts() {
        use ui_core::shortcuts::{CommentCommand, SidebarCommand};

        let replies = FixedAction::Comment(CommentCommand::ToggleReplies);
        let enqueue = FixedAction::Sidebar(SidebarCommand::Enqueue);
        let shift = HintMode::Held(Modifiers { shift: true, ..Default::default() });
        for (mode, label) in [(shift, "↩"), (HintMode::All, "⇧↩")] {
            for (active, inactive) in [(replies, enqueue), (enqueue, replies)] {
                let hints = FixedHints::resolve(
                    mode,
                    &ShortcutBindings::default(),
                    OperatingSystem::Mac,
                    |action| action == active,
                );
                assert_eq!(hints.keys(active), &[label]);
                assert!(hints.keys(inactive).is_empty());
            }
        }
    }

    #[test]
    fn changing_modifiers_replaces_the_previous_hints() {
        let bindings = ShortcutBindings::default();
        let hints = |modifiers| {
            ShortcutHints::resolve(
                HintMode::Held(modifiers),
                application_shortcuts(),
                &bindings,
                OperatingSystem::Mac,
                |_| true,
            )
        };
        let mut modifiers = Modifiers { platform: true, ..Default::default() };
        let primary = hints(modifiers);
        assert_eq!(primary.get(Shortcut::Search).as_deref(), Some("F"));
        assert_eq!(primary.get(Shortcut::ToggleWindowFullscreen), None);
        modifiers.control = true;
        let combined = hints(modifiers);
        assert_eq!(combined.get(Shortcut::Search), None);
        #[cfg(target_os = "macos")]
        assert_eq!(combined.get(Shortcut::ToggleWindowFullscreen).as_deref(), Some("F"));
    }

    #[test]
    fn hints_follow_effective_bindings_and_availability() {
        let mut bindings = ShortcutBindings::default();
        bindings.assign(Shortcut::Like, "shift-j".into());
        bindings.unbind(Shortcut::Coin);
        let hints = ShortcutHints::resolve(
            HintMode::All,
            player_shortcuts().chain(application_shortcuts()),
            &bindings,
            OperatingSystem::Mac,
            |action| action != Shortcut::Back,
        );
        assert_eq!(hints.get(Shortcut::Like).as_deref(), Some("⇧J"));
        assert_eq!(hints.get(Shortcut::Coin), None);
        assert_eq!(hints.get(Shortcut::Back), None);
        assert_eq!(hints.get(Shortcut::Favorite).as_deref(), Some("E"));
    }
}
