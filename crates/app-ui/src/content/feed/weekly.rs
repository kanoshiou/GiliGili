use std::{
    collections::BTreeSet,
    rc::{Rc, Weak},
};

use app_core::feed::{WeeklyIssue, WeeklyIssueDates};
use chrono::Datelike;
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, FontWeight, RenderOnce, ScrollHandle, SharedString,
    StyleRefinement, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Selectable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        list::ListItem,
        popover::Popover,
        scroll::ScrollableMask,
        searchable_list::SearchableListItem,
    },
    div,
    prelude::*,
    px, rems, rgb,
};

use super::{HomeTab, MainView, PageState, Read, video_episode};
use crate::{
    ListPlayback,
    ui::{
        Palette,
        browse::{CONTROL_HEIGHT, ghost_colors, sub_tab_row},
        page::list_playback_button,
        search_picker::{self, DismissOnConfirm},
        tabular_numbers,
    },
};

impl MainView {
    pub(super) fn weekly_toolbar(
        &self,
        page: &Rc<PageState>,
        width: f32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        const WEEKLY_DATES_MIN_WIDTH: f32 = 400.;

        sub_tab_row()
            .justify_between()
            .child(self.weekly_controls(
                page,
                width < WEEKLY_DATES_MIN_WIDTH * self.settings.scale(),
                palette,
                cx,
            ))
            .child(self.weekly_playback(page, palette, cx))
    }

    fn weekly_playback(
        &self,
        page: &Rc<PageState>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let home = page.feed().borrow();
        let feed = home.current(HomeTab::Weekly);
        let enabled = feed
            .and_then(|feed| home.lists.get(&feed).map(|state| (feed, state)))
            .is_some_and(|(feed, state)| self.playable_feed_cards(feed, state).next().is_some());
        let visit = Rc::downgrade(page);
        list_playback_button(
            "weekly-playback",
            enabled,
            "播放本期全部视频",
            palette,
            cx,
            move |view, action, window, cx| {
                let (Some(page), Some(feed)) = (view.active_page(&visit), feed) else {
                    return;
                };
                let entries = {
                    let home = page.feed().borrow();
                    if home.current(HomeTab::Weekly) != Some(feed) {
                        return;
                    }
                    let Some(state) = home.lists.get(&feed) else {
                        return;
                    };
                    view.playable_feed_cards(feed, state)
                        .map(|(card, id)| video_episode(card, id))
                        .collect()
                };
                if let Some(playback) = ListPlayback::new(entries, action, cx) {
                    view.open_list_playback(&playback, window, cx);
                }
            },
        )
    }

    fn weekly_controls(
        &self,
        page: &Rc<PageState>,
        compact: bool,
        palette: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let status = |label| {
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(rgb(palette.muted))
                .child(div().min_w_0().truncate().child(label))
        };
        let retry = || {
            let visit = Rc::downgrade(page);
            Button::new("retry-weekly")
                .small()
                .flex_none()
                .label("重新加载")
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(page) = view.active_page(&visit) {
                        Self::load_weekly_issues(&page, super::LoadMode::Refresh, cx);
                    }
                }))
        };
        let state = page.feed().borrow();
        match &state.weekly.read {
            Read::Ready(weekly) if weekly.selected().is_some() => {
                let step = |id, icon, label, index: Option<usize>| {
                    let target = index.and_then(|index| weekly.issues.get(index));
                    let number = target.map(|issue| issue.number);
                    weekly_button(id, palette, cx)
                        .icon(icon)
                        .w(rems(1.75))
                        .tooltip(label)
                        .disabled(number.is_none())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(number) = number {
                                view.select_weekly(number, cx);
                            }
                        }))
                };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(CONTROL_HEIGHT)
                    .child(step(
                        "older-weekly-issue",
                        IconName::ChevronLeft,
                        "上期",
                        Some(weekly.selected + 1),
                    ))
                    .child(WeeklyPicker {
                        issues: weekly.issues.clone(),
                        selected: weekly.selected,
                        compact,
                        palette,
                        view: cx.weak_entity(),
                        visit: Rc::downgrade(page),
                    })
                    .child(step(
                        "newer-weekly-issue",
                        IconName::ChevronRight,
                        "下期",
                        weekly.selected.checked_sub(1),
                    ))
                    .into_any_element()
            }
            Read::Ready(_) => status("暂无每周必看").child(retry()).into_any_element(),
            Read::Failed(error) => status("期数加载失败")
                .child(retry().tooltip(error.to_string()))
                .into_any_element(),
            Read::Idle | Read::Loading { .. } => status("正在加载期数…").into_any_element(),
        }
    }
}

fn weekly_button(id: &'static str, palette: Palette, cx: &App) -> Button {
    Button::new(id)
        .small()
        .h_full()
        .rounded_md()
        .custom(ghost_colors(palette.ink, palette, cx))
}

#[derive(IntoElement)]
struct WeeklyPicker {
    issues: Rc<[WeeklyIssue]>,
    selected: usize,
    compact: bool,
    palette: Palette,
    view: WeakEntity<MainView>,
    visit: Weak<PageState>,
}

impl RenderOnce for WeeklyPicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state("weekly-issue-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let issue = &self.issues[self.selected];
        let palette = self.palette;
        let label = if issue.subject.is_empty() {
            format!("切换每周必看期数 · {}", issue.name)
        } else {
            format!("切换每周必看期数 · {} · {}", issue.name, issue.subject)
        };
        let trigger =
            weekly_button("weekly-issue", palette, cx)
                .dropdown_caret(true)
                .track_focus(&focus)
                .font_features(tabular_numbers())
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(issue_label(issue.number))
                .children(
                    issue.dates.as_ref().filter(|_| !self.compact).map(|dates| {
                        div().ml_1().text_color(rgb(palette.muted)).child(date_range(dates))
                    }),
                );

        Popover::new("weekly-issue-popover")
            .trigger_style(StyleRefinement::default().h_full())
            .anchor(Anchor::TopCenter)
            .offset(px(4.))
            .w(rems(15.75))
            .max_w((window.viewport_size().width - px(16.)).max(px(0.)))
            .p_1()
            .trigger(trigger)
            .on_open_change(move |&open, window, cx| {
                if !open {
                    window.focus(&focus, cx);
                }
            })
            .content(move |_, window, cx| {
                let (issues, selected) = window
                    .use_keyed_state("weekly-issue-snapshot", cx, |_, _| {
                        (self.issues.clone(), self.selected)
                    })
                    .read(cx)
                    .clone();
                let view = self.view.clone();
                let visit = self.visit.clone();
                let (list, search) = search_picker::list_with_filters(
                    "weekly-issue-options",
                    window,
                    cx,
                    || {
                        let current = issues[selected].number;
                        search_picker::Options {
                            items: issue_options(&issues, None),
                            render_row: move |_, option: &IssueOption| {
                                issue_row(option, current, palette)
                            },
                            first_visible: Some(selected),
                            empty_label: "未找到匹配的期数",
                            empty_color: Some(rgb(palette.muted).into()),
                            dismiss: DismissOnConfirm::BeforeSelection,
                        }
                    },
                    move |number, _, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.active_page(&visit).is_some() {
                                view.select_weekly(number, cx);
                            }
                        });
                    },
                    "搜索主题、期数或年份…",
                );
                let field = search.render(cx);
                let filtered_issues = issues.clone();
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .child(field)
                    .child(year_filter(&issues, palette, window, cx, move |year, window, cx| {
                        search.replace_items(issue_options(&filtered_issues, year), window, cx);
                    }))
                    .child(list.max_h(rems(20.)).small())
            })
    }
}

#[derive(Clone)]
struct IssueOption(WeeklyIssue);

impl IssueOption {
    fn headline(&self) -> String {
        if self.0.subject.is_empty() {
            issue_label(self.0.number)
        } else {
            self.0.subject.clone()
        }
    }

    fn subtitle(&self) -> String {
        self.0.dates.as_ref().map_or_else(
            || self.0.name.clone(),
            |dates| {
                format!(
                    "{} · {}.{}",
                    issue_label(self.0.number),
                    dates.start.format("%Y"),
                    date_range(dates),
                )
            },
        )
    }
}

impl SearchableListItem for IssueOption {
    type Value = u32;

    fn title(&self) -> SharedString {
        format!("{} · {}", self.headline(), self.subtitle()).into()
    }

    fn value(&self) -> &u32 {
        &self.0.number
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        self.0.subject.to_lowercase().contains(&query)
            || self.0.name.to_lowercase().contains(&query)
            || issue_label(self.0.number).contains(&query)
            || issue_year(&self.0).is_some_and(|year| year.to_string().contains(&query))
    }
}

fn issue_year(issue: &WeeklyIssue) -> Option<i32> {
    issue.dates.map(|dates| dates.start.year()).or_else(|| {
        let (year, _) = issue.name.split_once('第')?;
        if year.len() != 4 {
            return None;
        }
        year.parse::<i32>().ok().filter(|year| *year > 0)
    })
}

fn issue_options(issues: &[WeeklyIssue], year: Option<i32>) -> Vec<IssueOption> {
    issues
        .iter()
        .filter(|issue| year.is_none_or(|year| issue_year(issue) == Some(year)))
        .cloned()
        .map(IssueOption)
        .collect()
}

fn year_filter(
    issues: &[WeeklyIssue],
    palette: Palette,
    window: &mut Window,
    cx: &mut App,
    on_change: impl Fn(Option<i32>, &mut Window, &mut App) + 'static,
) -> Div {
    let state = window.use_keyed_state("weekly-year-filter", cx, |_, _| None::<i32>);
    let scroll = window
        .use_keyed_state("weekly-year-scroll", cx, |_, _| ScrollHandle::new())
        .read(cx)
        .clone();
    let selected = *state.read(cx);
    let years: BTreeSet<_> = issues.iter().filter_map(issue_year).collect();
    let on_change = Rc::new(on_change);
    let accent = rgb(palette.accent);
    let colors = ButtonCustomVariant::new(cx)
        .foreground(rgb(palette.muted).into())
        .hover(*cx.theme().tokens.list_hover)
        .active(accent.opacity(0.14).into());
    let selected_colors = colors.hover(accent.opacity(0.19).into()).foreground(accent.into());
    div()
        .relative()
        .w_full()
        .h(rems(1.75))
        .flex_none()
        .child(
            div()
                .id("weekly-years")
                .flex()
                .size_full()
                .items_center()
                .gap_1()
                .px_1()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&scroll)
                .children(
                    std::iter::once(None)
                        .chain(years.into_iter().rev().map(Some))
                        .map(|year| {
                            let state = state.clone();
                            let on_change = on_change.clone();
                            Button::new(("weekly-year", year.unwrap_or_default() as usize))
                                .xsmall()
                                .flex_none()
                                .h(rems(1.375))
                                .px_2()
                                .text_xs()
                                .toggled(selected == year)
                                .selected(selected == year)
                                .custom(if selected == year { selected_colors } else { colors })
                                .label(year.map_or_else(|| "全部".to_owned(), |year| year.to_string()))
                                .on_click(move |_, window, cx| {
                                    let changed = state.update(cx, |selected, cx| {
                                        let next = year.filter(|_| *selected != year);
                                        if *selected == next {
                                            return None;
                                        }
                                        *selected = next;
                                        cx.notify();
                                        Some(next)
                                    });
                                    if let Some(year) = changed {
                                        on_change(year, window, cx);
                                    }
                                })
                        }),
                ),
        )
        .child(ScrollableMask::vertical_wheel(&scroll))
}

fn issue_row(option: &IssueOption, current: u32, palette: Palette) -> ListItem {
    let issue = &option.0;
    let current = issue.number == current;
    let accent = rgb(palette.accent);
    ListItem::new(issue.number as usize)
        .h(rems(3.125))
        .px_2()
        .py_0()
        .rounded_sm()
        .text_sm()
        .accessibility_label(option.title())
        .when(current, |row| row.bg(accent.opacity(0.1)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(palette.ink))
                                .child(option.headline()),
                        )
                        .when(current, |row| {
                            row.child(Icon::new(IconName::Check).small().flex_none().text_color(accent))
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .font_features(tabular_numbers())
                        .text_color(rgb(palette.muted))
                        .child(option.subtitle()),
                ),
        )
}

fn issue_label(number: u32) -> String {
    format!("第 {number} 期")
}

fn date_range(dates: &WeeklyIssueDates) -> String {
    format!("{}–{}", dates.start.format("%m.%d"), dates.end.format("%m.%d"))
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    #[test]
    fn issue_options_match_topic_number_year_and_name() {
        let issue = IssueOption(WeeklyIssue {
            number: 402,
            name: "2026第402期 11.27 - 12.03".into(),
            subject: "到底啥是黎曼猜想 Riemann".into(),
            dates: Some(WeeklyIssueDates {
                start: NaiveDate::from_ymd_opt(2026, 11, 27).unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            }),
        });
        for query in ["黎曼", "RIEMANN", "402", "第 402 期", "2026", "11.27 - 12.03"] {
            assert!(issue.matches(query), "{query}");
        }
        assert!(!issue.matches("2025"));
        assert_eq!(issue.headline(), "到底啥是黎曼猜想 Riemann");
        assert_eq!(issue.subtitle(), "第 402 期 · 2026.11.27–12.03");
    }

    #[test]
    fn issue_year_filter_combines_with_query_and_keeps_undated_issues_searchable() {
        let issues = [
            WeeklyIssue {
                number: 402,
                name: "2026第402期".into(),
                subject: "黎曼猜想".into(),
                dates: None,
            },
            WeeklyIssue {
                number: 354,
                name: "2025第354期".into(),
                subject: "黎曼曲面".into(),
                dates: None,
            },
            WeeklyIssue {
                number: 1,
                name: "特别篇".into(),
                subject: String::new(),
                dates: None,
            },
        ];
        let matches = |year, query| {
            issue_options(&issues, year)
                .into_iter()
                .filter(|issue| issue.matches(query))
                .map(|issue| *issue.value())
                .collect::<Vec<_>>()
        };
        assert_eq!(matches(None, "黎曼"), [402, 354]);
        assert_eq!(matches(Some(2025), "黎曼"), [354]);
        assert!(matches(Some(2025), "猜想").is_empty());
        assert_eq!(matches(None, "特别篇"), [1]);
        assert!(matches(Some(2026), "特别篇").is_empty());
        let special = IssueOption(issues[2].clone());
        assert_eq!(special.headline(), "第 1 期");
        assert_eq!(special.subtitle(), "特别篇");
    }
}
