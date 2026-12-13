use ui_core::services::DataWork;

use std::time::{Duration, Instant};

use app_core::segments::{
    Category, ConnectionError, PgcKind, Policy, Preferences, server_url, valid_user_id,
};
use gpui_kit::{
    Context, Div, Entity, Focusable, Stateful, Subscription, Task, Window,
    assets::IconName,
    base::input::InputState,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        switch::Switch,
    },
    div,
    prelude::*,
    px, rems, rgb,
};

use crate::ui::{
    Palette,
    settings::{
        SettingRow, RowLayout, hint, section, section_card, SECTION_GAP, inset_input, row_inset,
        settings_switch,
    },
    theme::segment_color,
};

use super::{
    choice, settings_input,
    controls::{divided_rows, commit_input, editable_stepper, disclosure_button},
};
use crate::{SettingsView, sponsor};

pub(super) const SPONSOR_BLOCK_TITLE: &str = "空降助手 · SponsorBlock";
const COMMON_CATEGORIES: [Category; 6] = [
    Category::Sponsor,
    Category::Selfpromo,
    Category::ExclusiveAccess,
    Category::Interaction,
    Category::Intro,
    Category::Outro,
];

fn extra_categories() -> impl Iterator<Item = Category> {
    Category::ALL
        .into_iter()
        .filter(|category| !COMMON_CATEGORIES.contains(category))
}

const COMMUNITY_HELP: &str =
    "社区提供的片段标记，自动跳过赞助、推广等内容。\n启用后会向社区服务器发送视频标识。";
const SERVER: &str = "服务器地址";
const USER_ID: &str = "私人用户 ID";
const MIN_DURATION: &str = "最短片段时长";

const RULES: &str = "跳过规则";
const ADVANCED: &str = "服务器与高级设置";

#[derive(Clone, Copy)]
enum Field {
    Server,
    UserId,
    Duration,
}

enum SegmentEdit {
    Server(String),
    UserId(String),
    Duration(f64),
}

impl Field {
    fn parse(self, input: &str) -> Result<SegmentEdit, &'static str> {
        let value = input.trim();
        match self {
            Self::Server => {
                if !value.is_empty() {
                    server_url(value)?;
                }
                Ok(SegmentEdit::Server(value.to_owned()))
            }
            Self::UserId if value.is_empty() || valid_user_id(value) => {
                Ok(SegmentEdit::UserId(value.to_owned()))
            }
            Self::UserId => Err("私人用户 ID 至少需要 30 个字符，且不能包含空白。"),
            Self::Duration => value
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.)
                .map(SegmentEdit::Duration)
                .ok_or("请输入有效的非负时长。"),
        }
    }
}

impl SegmentEdit {
    fn changed(&self, prefs: &Preferences) -> bool {
        match self {
            Self::Server(value) => *value != prefs.server,
            Self::UserId(value) => *value != prefs.user_id,
            Self::Duration(value) => *value != prefs.min_duration,
        }
    }

    fn apply(self, prefs: &mut Preferences) {
        match self {
            Self::Server(value) => prefs.server = value,
            Self::UserId(value) => prefs.user_id = value,
            Self::Duration(value) => prefs.min_duration = value,
        }
    }
}

pub(super) fn matches(query: &str) -> bool {
    [
        RULES,
        ADVANCED,
        "社区服务",
        "启用空降助手",
        SERVER,
        USER_ID,
        MIN_DURATION,
    ]
    .into_iter()
    .chain(Category::ALL.map(Category::label))
    .any(|label| label.to_lowercase().contains(query))
}

pub(crate) struct SegmentSettings {
    server: Entity<InputState>,
    user_id: Entity<InputState>,
    min_duration: Entity<InputState>,
    errors: [Option<String>; 3],
    probe: Probe,
    expanded_rules: bool,
    _input_events: [Subscription; 3],
}

enum Probe {
    Idle,
    Pending { _task: Task<()> },
    Complete(Result<Duration, ConnectionError>),
}

impl Probe {
    fn pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    fn feedback(&self, palette: Palette, cx: &Context<SettingsView>) -> Option<Div> {
        Some(match self {
            Self::Idle => return None,
            Self::Pending { .. } => hint("正在测试连接…", cx),
            Self::Complete(Ok(elapsed)) => hint(format!("可用 · {} ms", elapsed.as_millis()), cx)
                .text_color(rgb(palette.success.ink)),
            Self::Complete(Err(error)) => {
                hint(error.to_string(), cx).text_color(rgb(palette.warning.ink))
            }
        })
    }
}

impl SegmentSettings {
    pub(crate) fn new(prefs: &Preferences, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let server = settings_input(&prefs.server, Preferences::DEFAULT_SERVER, false, window, cx);
        let user_id = settings_input(&prefs.user_id, "至少 30 个字符", true, window, cx);
        let min_duration = settings_input(&prefs.min_duration.to_string(), "0", false, window, cx);
        let input_events = [
            (&server, Field::Server),
            (&user_id, Field::UserId),
            (&min_duration, Field::Duration),
        ]
        .map(|(input, field)| {
            commit_input(
                input,
                window,
                cx,
                move |view| {
                    view.segment_settings.errors[field as usize] = None;
                    if matches!(field, Field::Server) {
                        view.segment_settings.probe = Probe::Idle;
                    }
                },
                move |view, window, cx| view.commit_segment(field, window, cx),
            )
        });
        Self {
            server,
            user_id,
            min_duration,
            errors: Default::default(),
            probe: Probe::Idle,
            expanded_rules: false,
            _input_events: input_events,
        }
    }
}

#[derive(Clone, Copy)]
enum PolicySetting {
    Community(Category),
    Pgc(PgcKind),
}

impl PolicySetting {
    fn label(self) -> &'static str {
        match self {
            Self::Community(category) => category.label(),
            Self::Pgc(kind) => kind.label(),
        }
    }

    fn get(self, prefs: &Preferences) -> Policy {
        match self {
            Self::Community(category) => prefs.for_category(category),
            Self::Pgc(kind) => prefs.for_pgc(kind),
        }
    }

    fn policy_label(self, policy: Policy) -> &'static str {
        match (self, policy) {
            (Self::Community(_), Policy::ShowOnly) => "仅标记",
            (Self::Community(_), Policy::Disabled) => "关闭",
            _ => policy.label(),
        }
    }

    fn set(self, prefs: &mut Preferences, policy: Policy) {
        match self {
            Self::Community(category) => {
                prefs.categories.insert(category, policy);
            }
            Self::Pgc(PgcKind::Opening) => prefs.opening = policy,
            Self::Pgc(PgcKind::Ending) => prefs.ending = policy,
        }
    }
}

fn rule_section<V: 'static>(
    expanded: bool,
    control: impl Fn(Category) -> Div,
    set_expanded: fn(&mut V, bool),
    cx: &Context<V>,
) -> Div {
    let rule = |category: Category| {
        SettingRow::new(category.label(), control(category))
            .leading(
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(segment_color(category))
                    .debug_selector(move || format!("dot-{}", category.label())),
            )
            .render(cx)
    };
    let action = if expanded { "收起" } else { "展开" };
    let disclosure = row_inset().flex().items_center().child(
        disclosure_button(
            "sponsor-extra-categories",
            format!("{action}其余 {} 类片段", extra_categories().count()),
            expanded,
        )
        .debug_selector(|| "sponsor-extra-categories".into())
        .on_click(cx.listener(move |view, _, _, cx| {
            set_expanded(view, !expanded);
            cx.notify();
        })),
    );
    let rules = COMMON_CATEGORIES
        .into_iter()
        .map(rule)
        .chain([disclosure])
        .chain(extra_categories().filter(|_| expanded).map(rule));
    section(RULES, None, rules, cx)
}

impl SettingsView {
    fn sponsor_block_switch(&self, cx: &Context<Self>) -> Switch {
        settings_switch(
            "sponsor-block-enabled",
            "启用 SponsorBlock 空降助手",
            self.settings.segments.enabled,
            cx,
        )
        .on_change(cx.listener(|view, &enabled, window, cx| {
            let previous = view.settings.segments.server.clone();
            view.edit_settings(window, cx, |settings| settings.segments.set_enabled(enabled));
            let server = &view.settings.segments.server;
            if *server != previous {
                view.segment_settings.server.update(cx, |input, cx| {
                    input.set_value(server.clone(), window, cx);
                });
            }
            if !view.settings.segments.enabled {
                view.segment_settings.probe = Probe::Idle;
            } else if view.settings.segments.configured_server().is_none() {
                view.focus_segment_server(window, cx);
            }
        }))
    }

    pub(super) fn sponsor_entry(&self, palette: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let prefs = &self.settings.segments;
        let notice = sponsor::notice(prefs, cx);
        let summary = if !prefs.enabled {
            "未开启".to_owned()
        } else if let Some(notice) = notice {
            notice.label().to_owned()
        } else {
            format!("已开启 · {} 项规则", Category::ALL.len())
        };
        div().id("sponsor-block").child(
            crate::SettingsDetail::Sponsor.entry(
                hint(summary, cx)
                    .truncate()
                    .when(prefs.enabled && notice.is_some(), |s| s.text_color(rgb(palette.warning.ink))),
                cx,
            ),
        )
    }

    pub(super) fn sponsor_details(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let prefs = &self.settings.segments;
        let header = SettingRow::new("启用空降助手", self.sponsor_block_switch(cx))
            .help(COMMUNITY_HELP)
            .render(cx);
        let page = div()
            .flex()
            .flex_col()
            .gap(SECTION_GAP)
            .child(section_card([header], cx));
        if !prefs.enabled {
            return page;
        }
        let rules = rule_section(
            self.segment_settings.expanded_rules,
            |category| self.policy_choice(PolicySetting::Community(category), cx),
            |view, expanded| view.segment_settings.expanded_rules = expanded,
            cx,
        );
        page.child(rules).child(section(
            ADVANCED,
            None,
            sponsor::notice(prefs, cx)
                .map(|notice| self.sponsor_notice(notice, palette, cx).into_any_element())
                .into_iter()
                .chain([self.segment_server_rows(palette, cx).into_any_element()]),
            cx,
        ))
    }

    fn sponsor_notice(
        &self,
        notice: sponsor::Notice,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        row_inset()
            .id("sponsor-block-notice")
            .bg(rgb(palette.warning.tint))
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(rems(1.))
                    .flex_none()
                    .text_color(rgb(palette.warning.ink)),
            )
            .child(
                hint(notice.message(), cx)
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(palette.warning.ink)),
            )
            .child(
                Button::new("configure-sponsor-server")
                    .ghost()
                    .small()
                    .label("去配置")
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus_segment_server(window, cx);
                    })),
            )
    }

    fn focus_segment_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recheck_sponsor_server(cx);
        cx.defer_in(window, |view, window, cx| {
            view.segment_settings.server.read(cx).focus_handle(cx).focus(window, cx);
        });
    }

    fn segment_server_rows(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let fields = &self.segment_settings;
        let busy = DataWork::busy(cx);
        let error = |field: Field| {
            fields.errors[field as usize]
                .as_ref()
                .map(|e| hint(e.clone(), cx).text_color(cx.theme().danger))
        };
        let address = fields.server.read(cx).value();
        let server = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .child(
                div().flex_1().min_w_0().child(
                    inset_input(&fields.server, cx)
                        .disabled(busy)
                        .accessibility_id("sponsor-block-server")
                        .w_full(),
                ),
            )
            .when(address.trim() != Preferences::DEFAULT_SERVER, |row| {
                row.child(
                    Button::new("restore-sponsor-server")
                        .ghost()
                        .small()
                        .icon(IconName::RotateCcw)
                        .tooltip("恢复默认地址")
                        .accessibility_label("恢复默认地址")
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.segment_settings.server.update(cx, |input, cx| {
                                input.set_value(Preferences::DEFAULT_SERVER, window, cx)
                            });
                            view.commit_segment(Field::Server, window, cx);
                        })),
                )
            })
            .child(
                Button::new("test-sponsor-server")
                    .secondary()
                    .outline()
                    .small()
                    .label("测试连接")
                    .disabled(address.trim().is_empty() || fields.probe.pending() || busy)
                    .on_click(cx.listener(|view, _, _, cx| view.test_sponsor_server(cx))),
            );
        let duration = self.settings.segments.min_duration;
        let stepper = editable_stepper(
            MIN_DURATION,
            &fields.min_duration,
            "秒",
            "sponsor-block-min-duration",
            (duration == 0., false),
            |view, increase, window, cx| {
                let current = view.settings.segments.min_duration;
                let next = if increase {
                    current + 1.
                } else {
                    (current - 1.).max(0.)
                };
                view.segment_settings
                    .min_duration
                    .update(cx, |input, cx| input.set_value(next.to_string(), window, cx));
                view.commit_segment(Field::Duration, window, cx);
            },
            cx,
        );
        divided_rows(
            [
                SettingRow::new(SERVER, server)
                    .layout(RowLayout::Editor)
                    .help("公共服务器不可用时，可改用社区镜像或自建服务。")
                    .status(
                        error(Field::Server)
                            .or_else(|| fields.probe.feedback(palette, cx))
                            .map(IntoElement::into_any_element),
                    )
                    .render(cx),
                SettingRow::new(
                    USER_ID,
                    inset_input(&fields.user_id, cx)
                        .disabled(busy)
                        .accessibility_id("sponsor-block-user-id")
                        .w_full(),
                )
                .layout(RowLayout::Editor)
                .status(error(Field::UserId).map(IntoElement::into_any_element))
                .render(cx),
                SettingRow::new(MIN_DURATION, stepper)
                    .status(error(Field::Duration).map(IntoElement::into_any_element))
                    .render(cx),
            ],
            cx,
        )
    }

    pub(super) fn pgc_segment_settings(&self, cx: &Context<Self>) -> Div {
        div().flex().flex_wrap().gap_x_3().gap_y_2().max_w_full().children(
            [(PgcKind::Opening, "片头"), (PgcKind::Ending, "片尾")]
                .map(|(kind, label)| self.segment_policy(PolicySetting::Pgc(kind), label, cx)),
        )
    }

    fn segment_policy(
        &self,
        setting: PolicySetting,
        visible_label: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap_2()
            .items_center()
            .min_w_0()
            .child(div().text_sm().child(visible_label))
            .child(self.policy_choice(setting, cx))
    }

    fn policy_choice(&self, setting: PolicySetting, cx: &Context<Self>) -> Div {
        let label = setting.label();
        let current = setting.get(&self.settings.segments);
        let muted = matches!(setting, PolicySetting::Community(_))
            && matches!(current, Policy::ShowOnly | Policy::Disabled);
        div().w(rems(7.)).flex_none().child(
            choice(
                format!("segment-policy-{label}"),
                label,
                Policy::ALL.map(|policy| (policy, setting.policy_label(policy))),
                (current, setting.policy_label(current)),
                move |view, policy, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        setting.set(&mut settings.segments, policy)
                    });
                },
                cx,
            )
            .muted(muted),
        )
    }

    fn commit_segment(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if DataWork::busy(cx) {
            return;
        }
        let fields = &self.segment_settings;
        let input = match field {
            Field::Server => &fields.server,
            Field::UserId => &fields.user_id,
            Field::Duration => &fields.min_duration,
        };
        let edit = field.parse(&input.read(cx).value());
        self.segment_settings.errors[field as usize] = edit
            .map_err(str::to_owned)
            .and_then(|edit| {
                if !edit.changed(&self.settings.segments) {
                    return Ok(());
                }
                self.try_edit_settings(window, cx, |settings| edit.apply(&mut settings.segments))
            })
            .err();
        cx.notify();
    }

    pub(crate) fn recheck_sponsor_server(&mut self, cx: &mut Context<Self>) {
        if matches!(
            sponsor::notice(&self.settings.segments, cx),
            Some(sponsor::Notice::ConnectionFailed)
        ) && self.segment_settings.server.read(cx).value().trim() == self.settings.segments.server
        {
            self.test_sponsor_server(cx);
        }
    }

    fn test_sponsor_server(&mut self, cx: &mut Context<Self>) {
        let fields = &mut self.segment_settings;
        if fields.probe.pending() {
            return;
        }
        let Ok(server) = server_url(&fields.server.read(cx).value()) else {
            fields.probe = Probe::Complete(Err(ConnectionError::InvalidAddress));
            cx.notify();
            return;
        };
        let attempt = sponsor::connection(cx).update(cx, |state, _| state.begin_probe(&server));
        let api = crate::application(cx);
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let start = Instant::now();
                    api.segments().probe_server(&server).map(|()| start.elapsed())
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Some(attempt) = attempt {
                    sponsor::finish(attempt, result.map(|_| ()), cx);
                }
                view.segment_settings.probe = Probe::Complete(result);
                cx.notify();
            });
        });
        fields.probe = Probe::Pending { _task: task };
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_rules_keep_opening_and_ending_visible_and_cover_all_categories() {
        assert!(COMMON_CATEGORIES.contains(&Category::Intro));
        assert!(COMMON_CATEGORIES.contains(&Category::Outro));
        assert!(extra_categories().any(|category| category == Category::PoiHighlight));
        assert_eq!(extra_categories().count(), 6);
        let mut categories = COMMON_CATEGORIES.to_vec();
        categories.extend(extra_categories());
        categories.sort_unstable();
        assert_eq!(categories, Category::ALL);
    }

    #[test]
    fn segment_edits_validate_and_apply_independently() {
        let mut prefs = Preferences::default();
        prefs.set_enabled(true);
        let server = prefs.server.clone();
        assert!(Field::Server.parse("http://example.org").is_err());
        assert!(Field::UserId.parse("too short").is_err());
        Field::Duration.parse(" 0.25 ").unwrap().apply(&mut prefs);
        assert_eq!(prefs.server, server);
        assert_eq!(prefs.min_duration, 0.25);
        assert!(!Field::Duration.parse("0.250").unwrap().changed(&prefs));
        let id = "a".repeat(30);
        Field::UserId.parse(&id).unwrap().apply(&mut prefs);
        Field::Server.parse("https://example.org").unwrap().apply(&mut prefs);
        assert_eq!(prefs.user_id, id);
        assert_eq!(prefs.min_duration, 0.25);
        Field::UserId.parse("").unwrap().apply(&mut prefs);
        assert!(prefs.user_id.is_empty());
    }

    #[test]
    fn minimum_duration_rejects_invalid_input_and_accepts_zero() {
        for value in ["", "NaN", "inf", "-0.1", "1e999", "abc"] {
            assert!(Field::Duration.parse(value).is_err());
        }
        assert!(matches!(Field::Duration.parse("0"), Ok(SegmentEdit::Duration(0.))));
    }
}

#[cfg(all(test, debug_assertions))]
mod interaction_tests {
    use super::*;
    use gpui_kit::{Modifiers, TestAppContext, TestDispatcher, component::Root};

    struct Rules(bool);

    impl Render for Rules {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            rule_section(self.0, |_| div().w(rems(7.)), |view, expanded| view.0 = expanded, cx)
        }
    }

    #[test]
    fn disclosure_reveals_extra_rules_and_dots_precede_labels() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let rules = app.update(|cx| cx.new(|_| Rules(false)));
        let (_, cx) = app.add_window_view(|window, cx| Root::new(rules, window, cx));
        cx.run_until_parked();
        for expanded in [false, true, false] {
            for category in COMMON_CATEGORIES {
                assert!(cx.debug_bounds(category.label()).is_some());
            }
            for category in extra_categories() {
                assert_eq!(cx.debug_bounds(category.label()).is_some(), expanded);
            }
            let dot = cx.debug_bounds("dot-赞助").unwrap();
            let label = cx.debug_bounds("赞助").unwrap();
            assert!(dot.right() < label.left() && label.left() - dot.right() <= px(10.));
            let point = cx.debug_bounds("sponsor-extra-categories").unwrap().center();
            cx.simulate_click(point, Modifiers::default());
            cx.run_until_parked();
        }
    }
}
