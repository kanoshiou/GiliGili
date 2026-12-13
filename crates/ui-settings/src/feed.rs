use ui_core::services::DataWork;
use gpui_kit::{
    Context, Div, Entity, Subscription, Window,
    base::input::InputState,
    component::{ActiveTheme},
    prelude::*,
    rems,
};
use crate::{
    SettingsView,
    preferences::feed::{Filters, TitlePattern},
    ui::settings::{SettingRow, hint, inset_input},
    settings_input,
};
use super::{
    controls::{commit_input, editor_row, numeric_input},
    keywords::PreferenceKeywords,
};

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
            Self::Pattern => "标题正则",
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

pub(crate) struct FeedSettings {
    titles: PreferenceKeywords,
    categories: PreferenceKeywords,
    fields: [Entity<InputState>; Field::ALL.len()],
    errors: [Option<String>; Field::ALL.len()],
    _events: [Subscription; Field::ALL.len()],
}

const TITLES: &str = "标题关键词";
const CATEGORIES: &str = "分区关键词";

impl FeedSettings {
    pub(super) fn matches(query: &str) -> bool {
        [TITLES, CATEGORIES]
            .into_iter()
            .chain(Field::ALL.map(Field::label))
            .any(|label| label.contains(query))
            || "标题正则表达式".contains(query)
    }

    pub fn new(filters: &Filters, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let titles = PreferenceKeywords::new(|s| &mut s.feed.filters.titles, window, cx);
        let categories = PreferenceKeywords::new(|s| &mut s.feed.filters.categories, window, cx);
        let fields = Field::ALL
            .map(|field| settings_input(&field.saved(filters), field.placeholder(), false, window, cx));
        let events = Field::ALL.map(|field| {
            commit_input(
                &fields[field as usize],
                window,
                cx,
                move |view| view.feed_settings.errors[field as usize] = None,
                move |view, window, cx| view.commit_filter(field, window, cx),
            )
        });
        Self {
            titles,
            categories,
            fields,
            errors: Default::default(),
            _events: events,
        }
    }
}

impl SettingsView {
    fn commit_filter(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx) {
            return;
        }
        let input = self.feed_settings.fields[field as usize].read(cx).value();
        let value = input.trim();
        let saved = field.saved(&self.settings.feed.filters);
        let result = (|| {
            if value == saved {
                return Ok(());
            }
            if matches!(field, Field::Pattern) {
                let pattern = (!value.is_empty())
                    .then(|| TitlePattern::try_from(value.to_owned()))
                    .transpose()
                    .map_err(|error| format!("标题正则表达式无效。{error}"))?;
                return self.try_edit_settings(window, cx, |s| s.feed.filters.title_pattern = pattern);
            }
            let number = if value.is_empty() {
                0
            } else {
                value
                    .parse::<u64>()
                    .map_err(|_| format!("{}需要输入非负整数。", field.label()))?
            };
            if matches!(field, Field::Likes) && number > 100 {
                return Err("最低点赞率应在 0 至 100 之间。".to_owned());
            }
            self.try_edit_settings(window, cx, |s| match field {
                Field::Duration => s.feed.filters.min_seconds = number,
                Field::Views => s.feed.filters.min_views = number,
                Field::Likes => s.feed.filters.min_like_percent = number as u8,
                Field::Pattern => unreachable!(),
            })
        })();
        self.feed_settings.errors[field as usize] = result.err();
        cx.notify();
    }

    pub(super) fn feed_filter_rows(&self, cx: &Context<Self>) -> Vec<Div> {
        let draft = &self.feed_settings;
        let filters = &self.settings.feed.filters;
        let busy = DataWork::busy(cx);
        let pattern = Field::Pattern;
        let mut rows = vec![
            editor_row(TITLES, "", draft.titles.render(TITLES, &filters.titles, cx), None, cx),
            editor_row(
                CATEGORIES,
                "",
                draft.categories.render(CATEGORIES, &filters.categories, cx),
                None,
                cx,
            ),
            editor_row(
                pattern.label(),
                "用正则表达式匹配视频标题。匹配的内容会被过滤，留空关闭。",
                inset_input(&draft.fields[pattern as usize], cx)
                    .accessibility_id(pattern.label())
                    .disabled(busy)
                    .w_full(),
                draft.errors[pattern as usize].as_deref(),
                cx,
            ),
        ];
        rows.extend(Field::THRESHOLDS.map(|(field, unit)| {
            let input = numeric_input(&draft.fields[field as usize], unit, cx)
                .accessibility_id(field.label())
                .disabled(busy)
                .w(rems(9.));
            SettingRow::new(field.label(), input)
                .status(
                    draft.errors[field as usize]
                        .as_ref()
                        .map(|e| hint(e.clone(), cx).text_color(cx.theme().danger).into_any_element()),
                )
                .render(cx)
        }));
        rows
    }
}
