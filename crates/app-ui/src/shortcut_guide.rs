use std::time::Duration;

use gpui_kit::{Context, KeyUpEvent, Modifiers, SharedString, Subscription, Task, Window};
use ui_core::shortcuts::{FIXED, FixedScope, TabCommand, application_shortcuts, player_shortcuts, release_key};
use ui_kit::ui::keycaps::{HintMode, ShortcutHints};

use crate::{MainView, ShortcutHelp, navigation::Route};

const DELAY: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct ShortcutGuide {
    timer: Option<Task<()>>,
    help_key: Option<String>,
    visible: Option<HintMode>,
    pub(crate) hints: ShortcutHints,
    pub(crate) tabs: Vec<(usize, SharedString)>,
    pub(crate) settings_search: Option<SharedString>,
}

impl MainView {
    pub(crate) fn observe_guide(&self, window: &Window, cx: &mut Context<Self>) -> Subscription {
        let handle = window.window_handle();
        cx.observe_keystrokes(move |view, event, window, cx| {
            if window.window_handle() != handle || event.keystroke.is_modifier_key() {
                return;
            }
            if event.action.as_ref().is_some_and(|action| action.as_any().is::<ShortcutHelp>()) {
                if view.guide.help_key.is_none() {
                    view.clear_guide(cx);
                    view.guide.help_key = Some(release_key(&event.keystroke).to_owned());
                    view.schedule_guide(HintMode::All, window, cx);
                }
            } else {
                view.clear_guide(cx);
            }
        })
    }

    pub(crate) fn shortcut_help_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |view, window, cx| {
            if view.guide.help_key.is_none() {
                view.open_shortcut_help(window, cx);
            }
        });
    }

    pub(crate) fn guide_key_up(&mut self, event: &KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.guide.help_key.as_deref() == Some(release_key(&event.keystroke)) {
            let tap = self.guide.timer.is_some();
            self.clear_guide(cx);
            if tap {
                self.open_shortcut_help(window, cx);
            }
        }
    }

    pub(crate) fn guide_modifiers(&mut self, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if self.guide.help_key.is_some() {
            return;
        }
        if !modifiers.modified() || !guide_allowed(window) {
            self.clear_guide(cx);
        } else if self.guide.visible.is_some() {
            self.show_guide(HintMode::Held(modifiers), window, cx);
        } else {
            self.schedule_guide(HintMode::Held(modifiers), window, cx);
        }
    }

    fn schedule_guide(&mut self, mode: HintMode, window: &mut Window, cx: &mut Context<Self>) {
        self.guide.timer = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(DELAY).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.guide.timer = None;
                if guide_allowed(window) {
                    view.show_guide(mode, window, cx);
                } else {
                    view.clear_guide(cx);
                }
            });
        }));
    }

    pub(crate) fn clear_guide(&mut self, cx: &mut Context<Self>) {
        let visible = self.guide.visible.is_some();
        self.guide = ShortcutGuide::default();
        if visible {
            self.set_player_hints(ShortcutHints::default(), cx);
            cx.notify();
        }
    }

    fn set_player_hints(&self, hints: ShortcutHints, cx: &mut Context<Self>) {
        match self.history.current() {
            Route::Detail { view, .. } => view.update(cx, |player, cx| player.set_shortcut_hints(hints, cx)),
            Route::Live { view, .. } => view.update(cx, |player, cx| player.set_shortcut_hints(hints, cx)),
            _ => {}
        }
    }

    fn show_guide(&mut self, mode: HintMode, window: &Window, cx: &mut Context<Self>) {
        let os = cx.platform_info().os;
        let bindings = &self.settings.shortcuts;
        let hints = ShortcutHints::resolve(mode, application_shortcuts(), bindings, os, |action| {
            self.application_shortcut_available(action, cx)
        });
        self.guide.visible = Some(mode);
        self.guide.hints = hints;
        self.guide.tabs.clear();
        self.guide.settings_search = None;
        for fixed in FIXED {
            let target = match fixed.scope {
                FixedScope::Settings => None,
                FixedScope::Tabs(TabCommand::Position(index)) => Some(index),
                _ => continue,
            };
            if let Some(label) = bindings.fixed_keys(fixed).find_map(|key| mode.label(key, os)) {
                if let Some(index) = target {
                    self.guide.tabs.push((index, label.into()));
                } else {
                    self.guide.settings_search = Some(label.into());
                }
            }
        }
        if matches!(self.history.current(), Route::Detail { .. } | Route::Live { .. }) {
            self.set_player_hints(ShortcutHints::resolve(mode, player_shortcuts(), bindings, os, |action| {
                self.player_shortcut_available(action, window, cx)
            }), cx);
        }
        cx.notify();
    }
}

fn guide_allowed(window: &Window) -> bool {
    window.is_window_active() && !window.context_stack().iter().any(|context| {
        ["Input", "Modal", "Dialog", "PopupMenu", "PopoverContent", "Sheet", "AppMenuBar"]
            .iter().any(|name| context.contains(name))
    })
}
