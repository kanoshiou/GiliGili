use ui_core::services::DataWork;

use std::num::NonZeroU64;

use app_core::history::{History, HistoryResult, SearchHint};
use gpui_kit::{
    App, Context, Div, Entity, IntoElement, Stateful, Subscription, Window,
    base::input::{InputEvent, InputState},
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    rems,
};

use ui_core::accounts::numeric_uid;

use crate::{
    LocalHistory, SettingsView,
    ui::settings::{SettingRow, hint, inset_input, row_inset, settings_switch},
};

use super::{
    Card,
    keywords::{keyword_chip, virtual_chips, INLINE_CHIPS},
};
use ui_core::preferences::changes::{DataRestored, SearchSettingsChanged};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptionKind {
    Recording,
    Hint(SearchHint),
}

#[derive(Clone, Copy)]
struct SearchOption {
    kind: OptionKind,
    title: &'static str,
    description: &'static str,
}

const OPTIONS: [SearchOption; 5] = [
    SearchOption {
        kind: OptionKind::Recording,
        title: "记录搜索历史",
        description: "将之后搜索的关键词保存到本机，不影响已有记录。",
    },
    SearchOption {
        kind: OptionKind::Hint(SearchHint::Suggestions),
        title: "搜索联想",
        description: "输入关键词时显示相关搜索建议。",
    },
    SearchOption {
        kind: OptionKind::Hint(SearchHint::Hot),
        title: "热搜",
        description: "在搜索首页显示热门搜索。",
    },
    SearchOption {
        kind: OptionKind::Hint(SearchHint::Discovery),
        title: "搜索发现",
        description: "在搜索首页显示推荐关键词。",
    },
    SearchOption {
        kind: OptionKind::Hint(SearchHint::Default),
        title: "默认搜索词",
        description: "搜索框为空时显示推荐搜索词。",
    },
];

impl OptionKind {
    fn read(self, store: &dyn History) -> HistoryResult<bool> {
        match self {
            Self::Recording => store.search_recording_enabled(),
            Self::Hint(hint) => store.search_hint_visible(hint),
        }
    }

    fn write(self, enabled: bool, store: &dyn History) -> HistoryResult<()> {
        match self {
            Self::Recording => store.set_search_recording_enabled(enabled),
            Self::Hint(hint) => store.set_search_hint_visible(hint, enabled),
        }
    }
}

struct Saved {
    enabled: [bool; OPTIONS.len()],
    blocked: Vec<NonZeroU64>,
}

impl Saved {
    fn read(cx: &App) -> Result<Self, String> {
        with_history(cx, |store| {
            let mut enabled = [false; OPTIONS.len()];
            for (slot, option) in enabled.iter_mut().zip(OPTIONS) {
                *slot = option.kind.read(store)?;
            }
            Ok(Self { enabled, blocked: store.search_blocked_users()? })
        })
    }
}

fn with_history<T>(
    cx: &App,
    operation: impl FnOnce(&dyn History) -> HistoryResult<T>,
) -> Result<T, String> {
    operation(cx.global::<LocalHistory>().store()?).map_err(|error| error.to_string())
}

fn change_search_settings(
    hint: Option<SearchHint>,
    operation: impl FnOnce(&dyn History) -> HistoryResult<()>,
    cx: &mut App,
) -> Result<(), String> {
    with_history(cx, operation)?;
    cx.set_global(SearchSettingsChanged::new(hint));
    Ok(())
}

pub(crate) struct SearchSettings {
    saved: Result<Saved, String>,
    input: Entity<InputState>,
    option_error: Option<(OptionKind, String)>,
    block_error: Option<String>,
    _input_events: Subscription,
    _changes: Subscription,
    _restored: Subscription,
}

impl SearchSettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入 UID"));
        let events = cx.subscribe_in(&input, window, |view, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => view.add_search_block(window, cx),
            InputEvent::Change => {
                view.search_settings.block_error = None;
                cx.notify();
            }
            _ => {}
        });
        Self {
            saved: Saved::read(cx),
            input,
            option_error: None,
            block_error: None,
            _input_events: events,
            _changes: cx.observe_global::<SearchSettingsChanged>(SettingsView::refresh_search_settings),
            _restored: cx.observe_global::<DataRestored>(SettingsView::refresh_search_settings),
        }
    }
}

impl SettingsView {
    fn refresh_search_settings(&mut self, cx: &mut Context<Self>) {
        self.search_settings.saved = Saved::read(cx);
        cx.notify();
    }

    fn add_search_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx) {
            return;
        }
        let value = self.search_settings.input.read(cx).value();
        let Some(uid) = numeric_uid(value.trim()) else {
            self.search_settings.block_error = Some("请输入有效的数字 UID。".into());
            cx.notify();
            return;
        };
        if self.set_search_block(uid, true, cx) {
            self.search_settings
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn set_search_block(&mut self, uid: NonZeroU64, blocked: bool, cx: &mut Context<Self>) -> bool {
        self.search_settings.block_error =
            change_search_settings(None, |store| store.set_search_user_blocked(uid, blocked), cx)
                .err()
                .map(|error| {
                    crate::local_data(cx).record_error("无法更新搜索黑名单", &error);
                    format!("无法更新黑名单。{error}")
                });
        cx.notify();
        self.search_settings.block_error.is_none()
    }

    pub(super) fn search_setting_rows(
        &self,
        matches: impl Fn(Card, &str) -> bool,
        cx: &Context<Self>,
    ) -> Vec<(Card, Stateful<Div>)> {
        const BLACKLIST_LABEL: &str = "按 UID 屏蔽";
        let mut options = OPTIONS
            .into_iter()
            .enumerate()
            .filter(|(_, option)| matches(Card::SearchOptions, option.title));
        let blacklist = [BLACKLIST_LABEL, "解除屏蔽"]
            .into_iter()
            .any(|label| matches(Card::SearchBlacklist, label));
        let settings = &self.search_settings;
        let saved = match &settings.saved {
            Ok(saved) => saved,
            Err(error) => {
                let message = || {
                    row_inset()
                        .child(hint(format!("无法读取本地搜索设置。{error}"), cx))
                        .id("unavailable")
                };
                return [
                    options.next().is_some().then(|| (Card::SearchOptions, message())),
                    blacklist.then(|| (Card::SearchBlacklist, message())),
                ]
                .into_iter()
                .flatten()
                .collect();
            }
        };
        let busy = DataWork::busy(cx);
        let mut rows: Vec<_> = options
            .map(|(index, option)| {
                let control = settings_switch(option.title, option.title, saved.enabled[index], cx)
                    .disabled(busy)
                    .on_change(cx.listener(move |view, &enabled, _, cx| {
                        let hint = match option.kind {
                            OptionKind::Recording => None,
                            OptionKind::Hint(hint) => Some(hint),
                        };
                        view.search_settings.option_error =
                            change_search_settings(hint, |store| option.kind.write(enabled, store), cx)
                                .err()
                                .map(|error| {
                                    crate::local_data(cx).record_error("无法更新搜索选项", &error);
                                    (option.kind, format!("无法更新搜索选项。{error}"))
                                });
                        cx.notify();
                    }));
                let feedback = settings
                    .option_error
                    .as_ref()
                    .and_then(|(kind, error)| (*kind == option.kind).then(|| hint(error.clone(), cx)));
                let row = SettingRow::new(option.title, control)
                    .description(Some(
                        div().child(option.description).children(feedback).into_any_element(),
                    ))
                    .render(cx)
                    .id(option.title);
                (Card::SearchOptions, row)
            })
            .collect();
        if blacklist {
            rows.push((
                Card::SearchBlacklist,
                self.search_blacklist_row(BLACKLIST_LABEL, saved, busy, cx),
            ));
        }
        rows
    }

    fn search_blacklist_row(
        &self,
        title: &'static str,
        saved: &Saved,
        busy: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let settings = &self.search_settings;
        let empty = settings.input.read(cx).value().trim().is_empty();
        let form = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(
                div().min_w_0().w(rems(12.)).child(
                    inset_input(&settings.input, cx)
                        .accessibility_id("search-block-uid")
                        .disabled(busy),
                ),
            )
            .child(
                Button::new("add-search-block")
                    .label("屏蔽")
                    .secondary()
                    .outline()
                    .small()
                    .disabled(busy || empty)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.add_search_block(window, cx);
                    })),
            );
        div()
            .id(title)
            .child(
                SettingRow::new(title, form)
                    .description(Some(
                        "隐藏该 UID 发布的内容和对应的用户结果，仅影响本地搜索。".into_any_element(),
                    ))
                    .render(cx),
            )
            .children(
                settings
                    .block_error
                    .as_ref()
                    .map(|message| row_inset().pt_0().child(hint(message.clone(), cx))),
            )
            .children((!saved.blocked.is_empty()).then(|| {
                let chip = move |uid: NonZeroU64, cx: &Context<Self>| {
                    let label = format!("解除对 UID {uid} 的屏蔽");
                    keyword_chip(("remove-search-block", uid.get()), &uid.to_string(), busy)
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.set_search_block(uid, false, cx);
                        }))
                };
                let row = row_inset().pt_0();
                if saved.blocked.len() <= INLINE_CHIPS {
                    row.flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .children(saved.blocked.iter().map(|&uid| chip(uid, cx)))
                } else {
                    row.child(virtual_chips(
                        saved.blocked.len(),
                        self.settings.scale(),
                        cx,
                        move |view, index, cx| {
                            let uid = *view.search_settings.saved.as_ref().ok()?.blocked.get(index)?;
                            Some(chip(uid, cx))
                        },
                    ))
                }
            }))
    }
}
