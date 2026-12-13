use app_core::history::SearchHint;
use gpui_kit::{Context, Div, Stateful, Subscription, App, component::Disableable, prelude::*, rems};
use ui_core::{
    preferences::changes::{DataRestored, SearchSettingsChanged},
    services::DataWork,
};
use crate::{
    Card, LocalHistory, SettingsView,
    controls::{toggle_chip, toggle_group},
    ui::{
        Palette,
        settings::{SettingRow, hint, row_inset, settings_switch},
    },
};

const HISTORY: &str = "记录搜索历史";
const MODULES: &str = "搜索页显示";

fn label(hint: SearchHint) -> &'static str {
    match hint {
        SearchHint::Suggestions => "搜索联想",
        SearchHint::Hot => "热搜",
        SearchHint::Discovery => "搜索发现",
        SearchHint::Default => "默认词",
    }
}

struct Saved {
    recording: bool,
    modules: Vec<(SearchHint, bool)>,
    blocked: usize,
}

impl Saved {
    fn read(cx: &App) -> Result<Self, String> {
        let store = cx.global::<LocalHistory>().store()?;
        let mut modules = Vec::new();
        for module in SearchHint::ALL {
            modules.push((module, store.search_hint_visible(module).map_err(|e| e.to_string())?));
        }
        Ok(Self {
            recording: store.search_recording_enabled().map_err(|e| e.to_string())?,
            modules,
            blocked: store.search_blocked_users().map_err(|e| e.to_string())?.len(),
        })
    }
}

pub(crate) struct SearchSettings {
    saved: Result<Saved, String>,
    error: Option<(&'static str, String)>,
    _changes: Subscription,
    _restored: Subscription,
}

impl SearchSettings {
    pub(crate) fn new(cx: &mut Context<SettingsView>) -> Self {
        Self {
            saved: Saved::read(cx),
            error: None,
            _changes: cx.observe_global::<SearchSettingsChanged>(SettingsView::refresh_search_settings),
            _restored: cx.observe_global::<DataRestored>(SettingsView::refresh_search_settings),
        }
    }

    pub(super) fn blacklist_summary(&self) -> String {
        match &self.saved {
            Ok(saved) if saved.blocked == 0 => "平台与本地黑名单".into(),
            Ok(saved) => format!("仅在搜索中屏蔽 {} 人", saved.blocked),
            Err(_) => "搜索名单读取失败".into(),
        }
    }
}

impl SettingsView {
    fn refresh_search_settings(&mut self, cx: &mut Context<Self>) {
        self.search_settings.saved = Saved::read(cx);
        cx.notify();
    }

    fn set_search_option(&mut self, module: Option<SearchHint>, enabled: bool, cx: &mut Context<Self>) {
        let result = cx.global::<LocalHistory>().store().and_then(|store| {
            match module {
                Some(hint) => store.set_search_hint_visible(hint, enabled),
                None => store.set_search_recording_enabled(enabled),
            }
            .map_err(|e| e.to_string())
        });
        self.search_settings.error = match result {
            Ok(()) => {
                cx.set_global(SearchSettingsChanged::new(module));
                None
            }
            Err(error) => {
                crate::local_data(cx).record_error("无法更新搜索选项", &error);
                Some((
                    if module.is_some() { MODULES } else { HISTORY },
                    format!("无法更新搜索选项。{error}"),
                ))
            }
        };
        cx.notify();
    }

    pub(super) fn search_setting_rows(
        &self,
        matches: impl Fn(Card, &str) -> bool,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Vec<(Card, Stateful<Div>)> {
        let card = Card::Recommendations;
        let history = matches(card, HISTORY);
        let modules = matches(card, MODULES)
            || matches(card, "默认搜索词")
            || SearchHint::ALL.into_iter().any(|hint| matches(card, label(hint)));
        if !history && !modules {
            return Vec::new();
        }
        let settings = &self.search_settings;
        let saved = match &settings.saved {
            Ok(saved) => saved,
            Err(error) => {
                return vec![(
                    card,
                    row_inset()
                        .child(hint(format!("无法读取本地搜索设置。{error}"), cx))
                        .id("search-unavailable"),
                )];
            }
        };
        let busy = DataWork::busy(cx);
        let mut rows = Vec::new();
        let mut push = |title: &'static str, control: gpui_kit::AnyElement| {
            let feedback = settings
                .error
                .as_ref()
                .and_then(|(key, error)| (*key == title).then(|| error.clone().into_any_element()));
            rows.push((card, SettingRow::new(title, control).status(feedback).render(cx).id(title)));
        };
        if history {
            push(
                HISTORY,
                settings_switch(HISTORY, HISTORY, saved.recording, cx)
                    .disabled(busy)
                    .on_change(
                        cx.listener(|view, &enabled, _, cx| view.set_search_option(None, enabled, cx)),
                    )
                    .into_any_element(),
            );
        }
        if modules {
            push(
                MODULES,
                toggle_group()
                    .children(saved.modules.iter().map(|&(module, enabled)| {
                        let name = label(module);
                        toggle_chip(name, name, format!("显示{name}"), enabled, palette)
                            .w(rems(name.chars().count() as f32 + 3.))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.set_search_option(Some(module), !enabled, cx)
                            }))
                    }))
                    .into_any_element(),
            );
        }
        rows
    }
}
