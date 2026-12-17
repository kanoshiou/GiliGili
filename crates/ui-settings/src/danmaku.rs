mod cloud;

use std::num::NonZeroU64;

use gpui_kit::{
    AnyElement, App, Context, Div, Entity, Subscription, Window,
    assets::IconName,
    base::input::{Escape, InputEvent, InputState},
    component::{
        ActiveTheme, ColorName, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        tag::Tag,
    },
    div,
    prelude::*,
    rems, rgb,
};
use regex::Regex;
use ui_core::danmaku::RuleSync;

use crate::{
    CurrentSettings, Dismiss, SettingsView,
    preferences::{
        Settings,
        danmaku::{AREA_PRESETS, BLOCK_TYPES, Numeric, NumericSetting, Rule, RuleKind, Style},
    },
    ui::{
        Palette,
        page::{icon_button, interactive_row},
        settings::{
            CONTROL_HEIGHT, CONTROL_RADIUS, LABEL_SIZE, SettingRow, RowLayout, action_flow,
            control_border, hint, inset_input, row_inset,
        },
    },
};

use super::{
    Card,
    controls::{choice, segmented, step_control, toggle_chip, toggle_group},
    watching::{Detail, WatchRows},
};

const RULE_KINDS: [RuleKind; 3] = [RuleKind::Keyword, RuleKind::Regex, RuleKind::User];
const RULE_CHANGED: &str = "这条规则已更改，请重新选择。";
pub(super) const RULES_TITLE: &str = "屏蔽规则";
pub(super) const STYLE: &str = "弹幕样式";
const SEGMENTED_RULE_WIDTH: f32 = 480.;

struct RuleDraft {
    kind: RuleKind,
    input: Entity<InputState>,
    _input_events: Subscription,
}

impl RuleDraft {
    fn new(
        kind: RuleKind,
        text: String,
        submit: fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>),
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(rule_placeholder(kind));
            input.set_value(text, window, cx);
            input
        });
        let input_events =
            cx.subscribe_in(&input, window, move |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => submit(view, window, cx),
                InputEvent::Change if view.danmaku_rule_editor.error.take().is_some() => cx.notify(),
                _ => {}
            });
        Self { kind, input, _input_events: input_events }
    }

    fn set_kind(&mut self, kind: RuleKind, window: &mut Window, cx: &mut App) {
        self.kind = kind;
        self.input.update(cx, |input, cx| {
            input.set_placeholder(rule_placeholder(kind), window, cx);
        });
    }

    fn parse(&self, rules: &[Rule], editing: Option<usize>, cx: &App) -> Result<Rule, String> {
        let rule = parse_rule(self.kind, self.input.read(cx).value().trim())?;
        if rules
            .iter()
            .enumerate()
            .any(|(index, existing)| Some(index) != editing && existing == &rule)
        {
            return Err("这条规则已存在。".into());
        }
        Ok(rule)
    }
}

struct RuleEdit {
    index: usize,
    original: Rule,
    draft: RuleDraft,
}

impl RuleEdit {
    fn targets(&self, index: usize, rule: &Rule) -> bool {
        self.index == index && &self.original == rule
    }

    fn is_current(&self, rules: &[Rule]) -> bool {
        rules.get(self.index) == Some(&self.original)
    }
}

pub(crate) struct RuleEditor {
    cloud: Option<cloud::RuleList>,
    add: RuleDraft,
    edit: Option<RuleEdit>,
    error: Option<String>,
}

impl RuleEditor {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        Self {
            cloud: None,
            add: RuleDraft::new(
                RuleKind::Keyword,
                String::new(),
                SettingsView::add_danmaku_rule,
                window,
                cx,
            ),
            edit: None,
            error: None,
        }
    }

    pub(crate) fn discard_stale(&mut self, rules: &[Rule]) {
        if self.edit.as_ref().is_some_and(|edit| !edit.is_current(rules)) {
            self.edit = None;
        }
    }
}

impl SettingsView {
    pub(super) fn danmaku_rows(&self, rows: &mut WatchRows, palette: Palette, cx: &Context<Self>) {
        let prefs = &self.settings.danmaku;
        let toggle =
            |card, id, label, enabled, field| self.danmaku_toggle(card, id, label, enabled, field, cx);
        let number = |card, kind, id| self.danmaku_number(card, kind, id, cx);
        let defaults = Card::DanmakuDefaults;
        let filters = Card::DanmakuFilters;
        let area = Numeric::Area.setting();
        let cloud = Numeric::Cloud.setting();
        let cloud_levels = cloud.minimum..=cloud.maximum;
        rows.extend(
            [
                toggle(
                    defaults,
                    "danmaku-default-enabled",
                    "默认开启弹幕",
                    prefs.enabled,
                    |settings| &mut settings.danmaku.enabled,
                ),
                number(defaults, Numeric::Opacity, "danmaku-default-opacity"),
                (
                    defaults,
                    area.label,
                    "",
                    self.danmaku_number_choice("danmaku-default-area", area, AREA_PRESETS, cx),
                ),
                (
                    defaults,
                    "按类型显示",
                    "",
                    self.danmaku_default_types(palette, cx).into_any_element(),
                ),
            ],
            cx,
        );
        let direct =
            !rows.query.is_empty() && ("弹幕渲染".contains(rows.query) || "自定义".contains(rows.query));
        let current = prefs.style();
        let presets = segmented(
            "danmaku-style",
            Style::PRESETS,
            current,
            |view, style, window, cx| {
                view.edit_settings(window, cx, |settings| settings.danmaku.set_style(style));
            },
            cx,
        );
        let custom = rows
            .toggle(Detail::Danmaku, cx)
            .when(!Style::PRESETS.iter().any(|&(style, _)| style == current), |button| {
                button.text_color(rgb(palette.accent))
            });
        rows.add(
            (
                defaults,
                STYLE,
                "",
                action_flow()
                    .justify_end()
                    .child(presets)
                    .when(!direct, |controls| controls.child(custom))
                    .into_any_element(),
            ),
            cx,
        );
        let numbers = [
            (Numeric::WindowSize, "danmaku-font-size"),
            (Numeric::FullscreenSize, "danmaku-fullscreen-font-size"),
            (Numeric::Weight, "danmaku-font-weight"),
            (Numeric::Outline, "danmaku-outline"),
            (Numeric::LineHeight, "danmaku-line-height"),
        ];
        let expanded = direct || rows.expanded(Detail::Danmaku, cx) && rows.matches(defaults, STYLE);
        for group in numbers.chunks(3) {
            let fields = group
                .iter()
                .filter(|(kind, _)| {
                    expanded || !rows.query.is_empty() && kind.setting().label.contains(rows.query)
                })
                .map(|&(kind, id)| {
                    let (_, label, _, control) = number(defaults, kind, id);
                    (label, control)
                })
                .collect::<Vec<_>>();
            if !fields.is_empty() {
                rows.push(defaults, crate::ui::settings::grouped_controls(fields).id(group[0].1));
            }
        }
        let motion = crate::SettingsDetail::DanmakuMotion;
        if rows.matches(defaults, motion.title())
            || self
                .motion_rows(cx)
                .iter()
                .any(|(_, label, _, _)| rows.matches(defaults, label))
        {
            rows.push(
                defaults,
                div()
                    .id(motion.title())
                    .child(motion.entry(hint("时长、速度与悬停", cx), cx)),
            );
        }
        rows.extend(
            [
                (
                    filters,
                    cloud.label,
                    "等级越高，屏蔽的弹幕越多",
                    self.danmaku_number_choice("danmaku-default-cloud", cloud, cloud_levels, cx),
                ),
                toggle(
                    filters,
                    "danmaku-default-merge",
                    "合并重复弹幕",
                    prefs.merge,
                    |settings| &mut settings.danmaku.merge,
                ),
                toggle(
                    filters,
                    "danmaku-default-avoid-subjects",
                    "避开人物",
                    prefs.avoid_subjects,
                    |settings| &mut settings.danmaku.avoid_subjects,
                ),
            ],
            cx,
        );
        if rows.matches(filters, RULES_TITLE) {
            let local = prefs.rules.len();
            let summary = hint(
                match cx.global::<RuleSync>().rules.as_ref() {
                    Some(rules) => format!("B 站 {} 条 · 本地 {local} 条", rules.data.rules.len()),
                    None => format!("本地 {local} 条"),
                },
                cx,
            );
            let entry = crate::SettingsDetail::DanmakuRules.entry(summary, cx);
            rows.push(filters, div().id("manage-danmaku-rules").child(entry));
        }
    }

    fn danmaku_toggle(
        &self,
        card: Card,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        field: fn(&mut Settings) -> &mut bool,
        cx: &Context<Self>,
    ) -> crate::watching::Row {
        (
            card,
            label,
            "",
            self.settings_toggle(id, label, enabled, field, cx).into_any_element(),
        )
    }
    fn danmaku_number(
        &self,
        card: Card,
        kind: Numeric,
        id: &'static str,
        cx: &Context<Self>,
    ) -> crate::watching::Row {
        let setting = kind.setting();
        let value = setting.value(&self.settings.danmaku);
        (
            card,
            setting.label,
            "",
            step_control(
                id,
                setting.label,
                value,
                (setting.minimum, setting.maximum, setting.step),
                (setting.format)(value),
                move |view, next, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        setting.set(&mut settings.danmaku, next);
                    });
                },
                cx,
            )
            .into_any_element(),
        )
    }
    pub(super) fn motion_rows(&self, cx: &Context<Self>) -> Vec<crate::watching::Row> {
        let prefs = &self.settings.danmaku;
        let defaults = Card::DanmakuDefaults;
        let toggle =
            |card, id, label, enabled, field| self.danmaku_toggle(card, id, label, enabled, field, cx);
        let toggles = [
            toggle(
                defaults,
                "danmaku-fixed-speed",
                "固定滚动速度",
                prefs.fixed_speed,
                |settings| &mut settings.danmaku.fixed_speed,
            ),
            toggle(
                defaults,
                "danmaku-fixed-to-scroll",
                "固定改滚动",
                prefs.fixed_to_scroll,
                |settings| &mut settings.danmaku.fixed_to_scroll,
            ),
            toggle(
                defaults,
                "danmaku-hover-actions",
                "弹幕悬停操作",
                prefs.hover_actions,
                |settings| &mut settings.danmaku.hover_actions,
            ),
        ];
        let mut rows = vec![
            self.danmaku_number(defaults, Numeric::ScrollDuration, "danmaku-scroll-duration", cx),
            self.danmaku_number(defaults, Numeric::FixedDuration, "danmaku-fixed-duration", cx),
        ];
        rows.extend(toggles);
        rows
    }
    fn danmaku_number_choice(
        &self,
        id: &'static str,
        setting: NumericSetting,
        values: impl IntoIterator<Item = u16>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let value = setting.value(&self.settings.danmaku);
        let format = setting.format;
        choice(
            id,
            setting.label,
            values.into_iter().map(|value| (value, format(value))),
            (value, format(value)),
            move |view, value, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    setting.set(&mut settings.danmaku, value);
                });
            },
            cx,
        )
        .dropdown(rems(6.))
        .into_any_element()
    }

    fn danmaku_default_types(&self, palette: Palette, cx: &Context<Self>) -> impl IntoElement {
        let blocked = &self.settings.danmaku.blocked;
        toggle_group()
            .id("danmaku-default-types")
            .children(BLOCK_TYPES.map(|(kind, label)| {
                let shown = !blocked.contains(&kind);
                toggle_chip(
                    ("danmaku-default-type", kind as usize),
                    label,
                    format!("显示{label}弹幕"),
                    shown,
                    palette,
                )
                .w(rems(4.5))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.edit_settings(window, cx, |settings| {
                        let blocked = &mut settings.danmaku.blocked;
                        if !blocked.remove(&kind) {
                            blocked.insert(kind);
                        }
                    });
                }))
            }))
    }

    pub(super) fn danmaku_rule_controls(
        &self,
        row_width: f32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let rules = &self.settings.danmaku.rules;
        let add = &self.danmaku_rule_editor.add;
        let kinds = choice(
            "add-danmaku-rule-kind",
            "新增规则类型",
            RULE_KINDS.map(|kind| (kind, rule_kind_label(kind))),
            (add.kind, rule_kind_label(add.kind)),
            |view, kind, window, cx| {
                view.danmaku_rule_editor.add.set_kind(kind, window, cx);
                cx.notify();
            },
            cx,
        )
        .when(row_width < SEGMENTED_RULE_WIDTH, |choice| choice.dropdown(RULE_KIND_WIDTH));
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                SettingRow::new(
                    "新增规则",
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(div().flex_none().child(kinds))
                        .child(
                            inset_input(&add.input, cx)
                                .flex_1()
                                .min_w_0()
                                .aria_label("新增规则内容")
                                .accessibility_id("danmaku-rule-add-content"),
                        )
                        .child(
                            Button::new("add-danmaku-rule")
                                .small()
                                .primary()
                                .h(CONTROL_HEIGHT)
                                .flex_none()
                                .label("添加")
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.add_danmaku_rule(window, cx);
                                })),
                        ),
                )
                .layout(RowLayout::Editor)
                .help("对本机所有账号生效")
                .status(self.danmaku_rule_editor.error.as_ref().map(|message| {
                    hint(message.clone(), cx)
                        .text_color(rgb(palette.danger.ink))
                        .into_any_element()
                }))
                .render(cx),
            )
            .child(
                div()
                    .when(rules.is_empty(), |list| {
                        list.child(
                            row_inset()
                                .border_t_1()
                                .border_color(control_border(cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(hint("暂无本地屏蔽规则", cx)),
                        )
                    })
                    .when(!rules.is_empty(), |list| {
                        let scale = self.settings.scale();
                        let grid = crate::ui::grid::CardGrid::fit(row_width * scale, 0., 1);
                        let height = gpui_kit::px(44. * scale + 1.);
                        list.child(grid.items(rules.len(), height, cx, move |view, index, cx| {
                            let rule = view.settings.danmaku.rules.get(index)?;
                            Some(view.danmaku_rule_row(index, rule, palette, cx).into_any_element())
                        }))
                    }),
            )
    }

    fn danmaku_rule_row(&self, index: usize, rule: &Rule, palette: Palette, cx: &Context<Self>) -> Div {
        let row = row_inset().flex().items_center().gap_2();
        let actions = div().flex().flex_none().gap_1();
        let content = if let Some(edit) = self
            .danmaku_rule_editor
            .edit
            .as_ref()
            .filter(|edit| edit.targets(index, rule))
        {
            let draft = &edit.draft;
            row.id(("danmaku-rule-edit", index))
                .on_action(cx.listener(|view, _: &Escape, _, cx| {
                    view.cancel_danmaku_rule(cx);
                }))
                .on_action(cx.listener(|view, _: &Dismiss, _, cx| {
                    view.cancel_danmaku_rule(cx);
                }))
                .bg(cx.theme().ring.alpha(0.05))
                .child(
                    div().w(RULE_KIND_WIDTH).flex_none().child(
                        choice(
                            "edit-danmaku-rule-kind",
                            "编辑规则类型",
                            RULE_KINDS.map(|kind| (kind, rule_kind_label(kind))),
                            (draft.kind, rule_kind_label(draft.kind)),
                            |view, kind, window, cx| {
                                if let Some(edit) = &mut view.danmaku_rule_editor.edit {
                                    edit.draft.set_kind(kind, window, cx);
                                    cx.notify();
                                }
                            },
                            cx,
                        )
                        .dropdown(RULE_KIND_WIDTH),
                    ),
                )
                .child(
                    inset_input(&draft.input, cx)
                        .flex_1()
                        .min_w_0()
                        .aria_label("编辑规则内容")
                        .accessibility_id("danmaku-rule-edit-content")
                        .when(draft.kind != RuleKind::Keyword, |input| {
                            input.font_family(cx.theme().mono_font_family.clone())
                        }),
                )
                .child(
                    actions
                        .child(rule_icon("save-danmaku-rule", IconName::Check, "保存规则").on_click(
                            cx.listener(|view, _, window, cx| {
                                view.save_danmaku_rule(window, cx);
                            }),
                        ))
                        .child(rule_icon("cancel-danmaku-rule", IconName::X, "取消编辑").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.cancel_danmaku_rule(cx);
                            }),
                        )),
                )
                .into_any_element()
        } else {
            let (kind, text) = rule_parts(rule);
            let original = rule.clone();
            let removed = rule.clone();
            interactive_row(("danmaku-rule", index), palette)
                .child(
                    row.child(
                        div().w(RULE_KIND_WIDTH).flex_none().child(
                            match kind {
                                RuleKind::Keyword => Tag::secondary(),
                                RuleKind::Regex => Tag::color(ColorName::Blue),
                                RuleKind::User => Tag::color(ColorName::Purple),
                            }
                            .small()
                            .w(rems(52. / 14.))
                            .h(rems(22. / 14.))
                            .justify_center()
                            .text_size(rems(12. / 14.))
                            .rounded(CONTROL_RADIUS)
                            .child(rule_kind_label(kind)),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(LABEL_SIZE)
                            .truncate()
                            .when(kind != RuleKind::Keyword, |text| {
                                text.font_family(cx.theme().mono_font_family.clone())
                            })
                            .child(text),
                    )
                    .child(
                        actions
                            .child(
                                rule_icon("edit-danmaku-rule", IconName::Pencil, "编辑规则")
                                    .text_color(cx.theme().muted_foreground)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_danmaku_rule(index, &original, window, cx);
                                    })),
                            )
                            .child(
                                rule_icon("remove-danmaku-rule", IconName::Trash, "删除规则")
                                    .custom(
                                        ButtonCustomVariant::new(cx)
                                            .foreground(cx.theme().muted_foreground)
                                            .hover_foreground(rgb(palette.danger.ink).into()),
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.remove_danmaku_rule(index, &removed, window, cx);
                                    })),
                            ),
                    ),
                )
                .into_any_element()
        };
        div().border_t_1().border_color(control_border(cx)).child(content)
    }

    fn open_danmaku_rule(
        &mut self,
        index: usize,
        rule: &Rule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.global::<CurrentSettings>().0.danmaku.rules.get(index) != Some(rule) {
            self.rule_error(RULE_CHANGED, cx);
            return;
        }
        let (kind, text) = rule_parts(rule);
        let draft = RuleDraft::new(kind, text, Self::save_danmaku_rule, window, cx);
        draft.input.update(cx, |input, cx| input.focus(window, cx));
        self.danmaku_rule_editor.error = None;
        self.danmaku_rule_editor.edit = Some(RuleEdit { index, original: rule.clone(), draft });
        cx.notify();
    }

    fn rule_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.danmaku_rule_editor.error = Some(message.into());
        cx.notify();
    }

    pub(super) fn cancel_danmaku_rule(&mut self, cx: &mut Context<Self>) {
        self.danmaku_rule_editor.error = None;
        self.danmaku_rule_editor.edit = None;
        cx.notify();
    }

    fn add_danmaku_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rules = &cx.global::<CurrentSettings>().0.danmaku.rules;
        let result = self.danmaku_rule_editor.add.parse(rules, None, cx).and_then(|rule| {
            self.try_edit_settings(window, cx, |settings| settings.danmaku.rules.push(rule))
        });
        match result {
            Ok(()) => {
                self.danmaku_rule_editor.add.input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }
            Err(error) => self.rule_error(error, cx),
        }
    }

    fn save_danmaku_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.danmaku_rule_editor.edit else {
            return;
        };
        let rules = &cx.global::<CurrentSettings>().0.danmaku.rules;
        if !edit.is_current(rules) {
            self.cancel_danmaku_rule(cx);
            self.rule_error(RULE_CHANGED, cx);
            return;
        }
        let index = edit.index;
        let result = edit.draft.parse(rules, Some(index), cx).and_then(|rule| {
            self.try_edit_settings(window, cx, |settings| settings.danmaku.rules[index] = rule)
        });
        match result {
            Ok(()) => self.cancel_danmaku_rule(cx),
            Err(error) => self.rule_error(error, cx),
        }
    }

    fn remove_danmaku_rule(
        &mut self,
        index: usize,
        rule: &Rule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rules = &cx.global::<CurrentSettings>().0.danmaku.rules;
        if rules.get(index) != Some(rule) {
            self.rule_error(RULE_CHANGED, cx);
            return;
        }
        self.danmaku_rule_editor.error = None;
        self.danmaku_rule_editor.discard_stale(rules);
        if let Err(error) = self.try_edit_settings(window, cx, |settings| {
            settings.danmaku.rules.remove(index);
        }) {
            self.rule_error(error, cx);
            return;
        }
        if let Some(edit) = &mut self.danmaku_rule_editor.edit {
            match edit.index.cmp(&index) {
                std::cmp::Ordering::Equal => self.danmaku_rule_editor.edit = None,
                std::cmp::Ordering::Greater => edit.index -= 1,
                std::cmp::Ordering::Less => {}
            }
        }
        cx.notify();
    }
}

const RULE_KIND_WIDTH: gpui_kit::Rems = rems(6.5);

fn rule_icon(id: &'static str, icon: IconName, label: &'static str) -> Button {
    icon_button(id, icon, label).w(CONTROL_HEIGHT).h(CONTROL_HEIGHT)
}

fn rule_kind_label(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Keyword => "关键词",
        RuleKind::Regex => "正则",
        RuleKind::User => "UID",
    }
}

fn rule_placeholder(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Keyword => "输入关键词，按 Enter 提交…",
        RuleKind::Regex => "输入正则，如 ^剧透.*",
        RuleKind::User => "输入纯数字 UID",
    }
}

fn rule_parts(rule: &Rule) -> (RuleKind, String) {
    match rule {
        Rule::Keyword(text) => (RuleKind::Keyword, text.clone()),
        Rule::Regex(pattern) => (RuleKind::Regex, pattern.clone()),
        Rule::User(uid) => (RuleKind::User, uid.to_string()),
    }
}

fn parse_rule(kind: RuleKind, text: &str) -> Result<Rule, String> {
    if text.is_empty() {
        return Err("请输入规则内容。".into());
    }
    match kind {
        RuleKind::Keyword => Ok(Rule::Keyword(text.into())),
        RuleKind::Regex => Regex::new(text)
            .map(|_| Rule::Regex(text.into()))
            .map_err(|error| format!("正则表达式无效。{error}")),
        RuleKind::User => text
            .parse::<NonZeroU64>()
            .map(Rule::User)
            .map_err(|_| "请输入有效的用户 UID。".into()),
    }
}
