use ui_core::services::DataWork;

use gpui_kit::{
    Context, Div, ElementId, Entity, SharedString, Subscription, Window,
    assets::IconName,
    base::input::{InputEvent, InputState},
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    rems,
};

use crate::{
    SettingsView,
    preferences::{Settings, parse_keywords},
    ui::settings::inset_input,
};

pub(super) struct KeywordInput {
    input: Entity<InputState>,
    _events: Subscription,
}

impl KeywordInput {
    pub(super) fn new(
        placeholder: &'static str,
        submit: impl Fn(&mut SettingsView, &str, &mut Window, &mut Context<SettingsView>) -> bool + 'static,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let events =
            cx.subscribe_in(&input, window, move |view, input, event, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let value = input.read(cx).value();
                    if !value.trim().is_empty() && submit(view, &value, window, cx) {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            });
        Self { input, _events: events }
    }

    pub(super) fn clear(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub(super) fn value(&self, cx: &Context<SettingsView>) -> SharedString {
        self.input.read(cx).value()
    }

    pub(super) fn render(
        &self,
        id: &'static str,
        words: &[String],
        scale: f32,
        lookup: impl Fn(&mut SettingsView, usize) -> Option<String> + Copy + 'static,
        remove: impl Fn(&mut SettingsView, &str, &mut Window, &mut Context<SettingsView>) + Copy + 'static,
        cx: &Context<SettingsView>,
    ) -> Div {
        let busy = DataWork::busy(cx);
        let chip = move |index, word: String, cx: &Context<SettingsView>| {
            keyword_chip(("remove-keyword", index), &word, busy)
                .tooltip(word.clone())
                .on_click(cx.listener(move |view, _, window, cx| remove(view, &word, window, cx)))
        };
        div().child(
            div()
                .id(id)
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .flex_basis(rems(13.))
                        .min_w_0()
                        .max_w_full()
                        .child(inset_input(&self.input, cx).accessibility_id(id).disabled(busy)),
                )
                .when(words.len() <= INLINE_CHIPS, |row| {
                    row.children(
                        words
                            .iter()
                            .enumerate()
                            .map(|(index, word)| chip(index, word.clone(), cx)),
                    )
                })
                .when(words.len() > INLINE_CHIPS, |row| {
                    row.child(virtual_chips(words.len(), scale, cx, move |view, index, cx| {
                        Some(chip(index, lookup(view, index)?, cx))
                    }))
                }),
        )
    }
}

pub(super) const INLINE_CHIPS: usize = 12;

pub(super) fn virtual_chips(
    count: usize,
    scale: f32,
    cx: &Context<SettingsView>,
    chip: impl Fn(&mut SettingsView, usize, &Context<SettingsView>) -> Option<Button> + 'static,
) -> Div {
    let grid = crate::ui::grid::CardGrid::fit(1., 8. * scale, 3);
    div()
        .w_full()
        .child(grid.items(count, gpui_kit::px(28. * scale), cx, move |view, index, cx| {
            Some(div().min_w_0().child(chip(view, index, cx)?).into_any_element())
        }))
}

pub(super) fn keyword_chip(id: impl Into<ElementId>, word: &str, disabled: bool) -> Button {
    Button::new(id)
        .secondary()
        .outline()
        .rounded_full()
        .small()
        .max_w_full()
        .icon(IconName::X)
        .child(div().min_w_0().truncate().child(word.to_owned()))
        .accessibility_label(format!("移除关键词 {word}"))
        .disabled(disabled)
}

pub(super) fn append_keywords(words: &mut Vec<String>, input: &str) {
    for word in parse_keywords(input) {
        if !words.contains(&word) {
            words.push(word);
        }
    }
}

pub(crate) struct PreferenceKeywords {
    editor: KeywordInput,
    preference: fn(&mut Settings) -> &mut Vec<String>,
}

impl PreferenceKeywords {
    pub(crate) fn new(
        preference: fn(&mut Settings) -> &mut Vec<String>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let editor = KeywordInput::new(
            "输入关键词，回车添加",
            move |view, input, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    append_keywords(preference(settings), input);
                });
                view.settings_error.is_none()
            },
            window,
            cx,
        );
        Self { editor, preference }
    }

    pub(crate) fn clear(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.editor.clear(window, cx);
    }

    pub(super) fn render(&self, id: &'static str, saved: &[String], cx: &Context<SettingsView>) -> Div {
        let preference = self.preference;
        self.editor.render(
            id,
            saved,
            cx.global::<ui_core::services::CurrentSettings>().0.scale(),
            move |view, index| preference(&mut view.settings).get(index).cloned(),
            move |view, word, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    preference(settings).retain(|value| value != word);
                });
            },
            cx,
        )
    }
}
