use ui_core::services::DataWork;

use gpui_kit::{
    Context, Div, Entity, IntoElement, SharedString, Subscription, Window,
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
    preferences::feed::{Filters, TitlePattern},
    ui::settings::{LABEL_SIZE, action_footer, form_status, inset_input},
};

use super::{
    controls::{field, numeric_input},
    keywords::{KeywordInput, append_keywords},
};

#[derive(Clone, Copy)]
enum Keyword {
    Title,
    Category,
}

impl Keyword {
    const ALL: [Self; 2] = [Self::Title, Self::Category];

    fn label(self) -> &'static str {
        match self {
            Self::Title => "标题关键词",
            Self::Category => "分区关键词",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Title => "输入关键词，回车添加",
            Self::Category => "输入分区名，回车添加",
        }
    }

    fn saved(self, filters: &Filters) -> &[String] {
        match self {
            Self::Title => &filters.titles,
            Self::Category => &filters.categories,
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Pattern,
    Duration,
    Views,
    Likes,
}

impl Field {
    const THRESHOLDS: [(Self, &'static str); 3] =
        [(Self::Duration, "秒"), (Self::Views, "次"), (Self::Likes, "%")];
    const ALL: [Self; 4] = [Self::Pattern, Self::Duration, Self::Views, Self::Likes];

    fn label(self) -> &'static str {
        match self {
            Self::Pattern => "标题正则（高级）",
            Self::Duration => "最短时长",
            Self::Views => "最低播放量",
            Self::Likes => "最低点赞率",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Pattern => "留空关闭正则过滤",
            _ => "不限",
        }
    }

    fn saved(self, filters: &Filters) -> String {
        let value = match self {
            Self::Pattern => {
                return filters
                    .title_pattern
                    .as_ref()
                    .map_or("", TitlePattern::as_str)
                    .to_owned();
            }
            Self::Duration => filters.min_seconds,
            Self::Views => filters.min_views,
            Self::Likes => u64::from(filters.min_like_percent),
        };
        if value == 0 {
            String::new()
        } else {
            value.to_string()
        }
    }
}

struct KeywordDraft {
    editor: KeywordInput,
    words: Vec<String>,
}

pub(crate) struct FeedSettings {
    keywords: [KeywordDraft; Keyword::ALL.len()],
    fields: [Entity<InputState>; Field::ALL.len()],
    validation: Option<String>,
    _events: [Subscription; Field::ALL.len()],
}

impl FeedSettings {
    pub(super) fn matches(query: &str) -> bool {
        Keyword::ALL
            .map(Keyword::label)
            .into_iter()
            .chain(Field::ALL.map(Field::label))
            .any(|label| label.contains(query))
            || "标题正则表达式".contains(query)
    }

    pub fn new(filters: &Filters, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let keywords = Keyword::ALL.map(|keyword| KeywordDraft {
            editor: KeywordInput::new(
                keyword.placeholder(),
                move |view, input, _, _| {
                    append_keywords(&mut view.feed_settings.keywords[keyword as usize].words, input);
                    true
                },
                window,
                cx,
            ),
            words: keyword.saved(filters).to_vec(),
        });
        let fields = Field::ALL.map(|field| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(field.placeholder());
                input.set_value(field.saved(filters), window, cx);
                input
            })
        });
        let events = fields.each_ref().map(|input| {
            cx.subscribe(input, |view, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    view.feed_settings.validation = None;
                    cx.notify();
                }
            })
        });
        Self {
            keywords,
            fields,
            validation: None,
            _events: events,
        }
    }

    fn value(&self, field: Field, cx: &Context<SettingsView>) -> SharedString {
        self.fields[field as usize].read(cx).value()
    }

    fn integer(&self, field: Field, cx: &Context<SettingsView>) -> Result<u64, String> {
        let input = self.value(field, cx);
        let input = input.trim();
        if input.is_empty() {
            return Ok(0);
        }
        input
            .parse::<u64>()
            .map_err(|_| format!("{}需要输入非负整数。", field.label()))
    }

    fn words(&self, keyword: Keyword, cx: &Context<SettingsView>) -> Vec<String> {
        let draft = &self.keywords[keyword as usize];
        let mut words = draft.words.clone();
        append_keywords(&mut words, &draft.editor.value(cx));
        words
    }

    fn changed(&self, saved: &Filters, cx: &Context<SettingsView>) -> bool {
        Keyword::ALL.into_iter().any(|keyword| {
            let draft = &self.keywords[keyword as usize];
            draft.words != keyword.saved(saved) || !draft.editor.value(cx).trim().is_empty()
        }) || self.value(Field::Pattern, cx).trim()
            != saved.title_pattern.as_ref().map_or("", TitlePattern::as_str)
            || self.integer(Field::Duration, cx) != Ok(saved.min_seconds)
            || self.integer(Field::Views, cx) != Ok(saved.min_views)
            || self.integer(Field::Likes, cx) != Ok(u64::from(saved.min_like_percent))
    }

    fn filters(&self, before: &Filters, cx: &Context<SettingsView>) -> Result<Filters, String> {
        let pattern = self.value(Field::Pattern, cx);
        let pattern = pattern.trim();
        let title_pattern = if pattern.is_empty() {
            None
        } else {
            Some(
                TitlePattern::try_from(pattern.to_owned())
                    .map_err(|error| format!("标题正则表达式无效。{error}"))?,
            )
        };
        let likes = self.integer(Field::Likes, cx)?;
        if likes > 100 {
            return Err("最低点赞率应在 0 至 100 之间。".into());
        }
        Ok(Filters {
            titles: self.words(Keyword::Title, cx),
            title_pattern,
            categories: self.words(Keyword::Category, cx),
            min_seconds: self.integer(Field::Duration, cx)?,
            min_views: self.integer(Field::Views, cx)?,
            min_like_percent: likes as u8,
            ..before.clone()
        })
    }

    fn sync(&mut self, saved: &Filters, window: &mut Window, cx: &mut Context<SettingsView>) {
        for (draft, kind) in self.keywords.iter_mut().zip(Keyword::ALL) {
            draft.words = kind.saved(saved).to_vec();
            draft.editor.clear(window, cx);
        }
        for (input, field) in self.fields.iter().zip(Field::ALL) {
            input.update(cx, |input, cx| input.set_value(field.saved(saved), window, cx));
        }
    }
}

impl SettingsView {
    pub(super) fn feed_filter_controls(&self, row_width: f32, cx: &Context<Self>) -> Div {
        let draft = &self.feed_settings;
        let changed = draft.changed(&self.settings.feed.filters, cx);
        let busy = DataWork::busy(cx);
        let pattern = Field::Pattern;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(Keyword::ALL.map(|keyword| {
                let label = keyword.label();
                let words = &draft.keywords[keyword as usize];
                rule_field(
                    label,
                    words.editor.render(
                        label,
                        &words.words,
                        self.settings.scale(),
                        move |view, index| {
                            view.feed_settings.keywords[keyword as usize].words.get(index).cloned()
                        },
                        move |view, word, _, cx| {
                            view.feed_settings.keywords[keyword as usize]
                                .words
                                .retain(|value| value != word);
                            cx.notify();
                        },
                        cx,
                    ),
                )
            }))
            .child(rule_field(
                pattern.label(),
                inset_input(&draft.fields[pattern as usize], cx)
                    .accessibility_id(pattern.label())
                    .disabled(busy),
            ))
            .child(
                div()
                    .grid()
                    .grid_cols(if row_width >= 350. { 3 } else { 1 })
                    .gap_3()
                    .children(Field::THRESHOLDS.map(|(entry, unit)| {
                        let label = entry.label();
                        let input = numeric_input(&draft.fields[entry as usize], unit, cx)
                            .accessibility_id(label)
                            .disabled(busy);
                        field(label, None, input, cx)
                    })),
            )
            .child(action_footer(
                (changed || draft.validation.is_some())
                    .then(|| form_status(changed, draft.validation.as_deref(), "已应用", cx)),
                Button::new("save-feed-filters")
                    .secondary()
                    .outline()
                    .small()
                    .label("应用过滤规则")
                    .disabled(!changed || busy)
                    .on_click(cx.listener(|view, _, window, cx| {
                        match view.feed_settings.filters(&view.settings.feed.filters, cx) {
                            Ok(filters) => {
                                view.feed_settings.validation = None;
                                view.edit_settings(window, cx, |settings| {
                                    settings.feed.filters = filters
                                });
                                if view.settings_error.is_none() {
                                    view.feed_settings.sync(&view.settings.feed.filters, window, cx);
                                }
                            }
                            Err(error) => {
                                view.feed_settings.validation = Some(error);
                                cx.notify();
                            }
                        }
                    })),
            ))
    }
}

fn rule_field(label: &'static str, input: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .child(div().w(rems(10.)).max_w_full().text_size(LABEL_SIZE).child(label))
        .child(div().flex_1().flex_basis(rems(13.)).min_w_0().max_w_full().child(input))
}
