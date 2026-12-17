use std::{borrow::Cow, cell::RefCell, rc::Rc, sync::Arc};

use app_core::danmaku::{AccountRule, BlockRule, RuleChange};
use gpui_kit::{
    Anchor, App, ClipboardItem, Context, Div, Entity, Subscription, UniformListScrollHandle, Window,
    assets::IconName,
    base::input::{InputEvent, InputState},
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        popover::Popover,
        scroll::Scrollbar,
    },
    div,
    prelude::*,
    px, rems, uniform_list,
};
use ui_core::danmaku::{CloudRules, RuleSync};

use super::{RULE_KINDS, RuleKind, SettingsView};
use crate::ui::{
    self, Palette,
    page::icon_button,
    settings::{
        CONTROL_RADIUS, LABEL_SIZE, SECTION_PADDING, SettingRow, action_flow, control_border, hint,
        inset_input, input_surface, segmented_control, row_inset,
    },
};

pub(super) struct RuleList {
    source: Arc<CloudRules>,
    kind: Option<RuleKind>,
    search: Entity<InputState>,
    _events: Subscription,
    matches: Vec<usize>,
    duplicate: bool,
    clear_after_add: bool,
    layout: RefCell<(f32, Rc<Vec<Row>>)>,
    scroll: UniformListScrollHandle,
}

fn parts(rule: &BlockRule) -> (RuleKind, Cow<'_, str>) {
    match rule {
        BlockRule::Keyword(word) => (RuleKind::Keyword, word.into()),
        BlockRule::Regex(pattern) => (RuleKind::Regex, pattern.into()),
        BlockRule::User(hash) => (RuleKind::User, hash.to_string().into()),
    }
}

fn matching(rules: &[AccountRule], kind: Option<RuleKind>, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    rules
        .iter()
        .enumerate()
        .filter_map(|(index, rule)| {
            let (category, text) = parts(&rule.value);
            (kind.is_none_or(|selected| selected == category)
                && (query.is_empty() || text.to_lowercase().contains(&query)))
            .then_some(index)
        })
        .collect()
}

const ROW_HEIGHT: f32 = 31.;
const MAX_ROWS: usize = 7;
const LIST_INSET: f32 = 10.;

type Row = Vec<usize>;

fn pack(rules: &[AccountRule], matches: &[usize], width: f32) -> Vec<Row> {
    let mut rows = Vec::new();
    for kind in RULE_KINDS {
        let mut row = Vec::new();
        let mut available = width;
        for &index in matches {
            let size = match (&rules[index].value, kind) {
                (BlockRule::Keyword(text), RuleKind::Keyword) => {
                    text.chars().map(|c| if c.is_ascii() { 8. } else { 14. }).sum::<f32>() + 41.
                }
                (BlockRule::User(_), RuleKind::User) => 131.,
                (BlockRule::Regex(_), RuleKind::Regex) => width,
                _ => continue,
            };
            if !row.is_empty() && (size > available || kind == RuleKind::Regex) {
                rows.push(std::mem::take(&mut row));
                available = width;
            }
            row.push(index);
            available -= size;
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    rows
}

fn rule_chip(source: &Arc<CloudRules>, index: usize, palette: Palette, cx: &App) -> Div {
    let entry = &source.data.rules[index];
    let (kind, text) = parts(&entry.value);
    let text = text.into_owned();
    let unsupported = source.unsupported.contains(&index);
    let tooltip = if unsupported {
        format!("正则不兼容，未生效 · 点击复制 {text}")
    } else {
        format!("点击复制 {text}")
    };
    let label = text.clone();
    let copy = Button::new(("cloud-rule", index))
        .ghost()
        .small()
        .h(rems(25. / 14.))
        .px_2()
        .min_w_0()
        .max_w_full()
        .when(kind != RuleKind::Regex, |chip| chip.rounded_full())
        .when(kind == RuleKind::Regex, |chip| chip.flex_1().justify_start())
        .when(kind == RuleKind::User, |chip| {
            chip.child(
                Icon::new(IconName::User)
                    .size(rems(12. / 14.))
                    .text_color(cx.theme().muted_foreground),
            )
        })
        .when(unsupported, |chip| chip.text_color(gpui_kit::rgb(palette.danger.ink)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(LABEL_SIZE)
                .when(kind != RuleKind::Keyword, |cell| {
                    cell.font_family(cx.theme().mono_font_family.clone())
                })
                .child(text.clone()),
        )
        .tooltip(tooltip)
        .accessibility_label(format!("复制规则 {text}"))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())));
    let chip = div()
        .flex()
        .items_center()
        .min_w_0()
        .max_w_full()
        .group("cloud-chip")
        .bg(palette.subtle_fill())
        .rounded(CONTROL_RADIUS)
        .when(kind != RuleKind::Regex, |chip| chip.rounded_full())
        .when(kind == RuleKind::Regex, |chip| chip.w_full())
        .child(copy);
    let Some(id) = entry.id else { return chip };
    let source = source.clone();
    chip.child(remove_button(id, label, cx, move |cx| {
        RuleSync::change(&source, RuleChange::Remove(id), cx);
    }))
}

fn remove_button(
    id: std::num::NonZeroU64,
    label: String,
    cx: &App,
    remove: impl Fn(&mut App) + Clone + 'static,
) -> Div {
    let sync = cx.global::<RuleSync>();
    let removing = sync.pending.as_deref() == Some(&RuleChange::Remove(id));
    let trigger = Button::new(("remove-cloud-rule", id.get()))
        .ghost()
        .small()
        .debug_selector(move || format!("remove-cloud-rule-{id}"))
        .tooltip("从 B 站移除")
        .accessibility_label(format!("从 B 站移除 {label}"))
        .w(rems(18. / 14.))
        .h(rems(20. / 14.))
        .px_0()
        .disabled(sync.loading() || sync.pending.is_some())
        .when(removing, |trigger| trigger.icon(IconName::X).loading(!cx.reduce_motion()))
        .when(!removing, |trigger| {
            trigger.child(
                div()
                    .flex()
                    .items_center()
                    .opacity(0.)
                    .group_hover("cloud-chip", |icon| icon.opacity(1.))
                    .child(Icon::new(IconName::X).size(rems(13. / 14.))),
            )
        });
    let popover = Popover::new(("remove-cloud-confirm", id.get()))
        .anchor(Anchor::TopCenter)
        .trigger(trigger)
        .p_3()
        .content(move |_, _, cx| {
            let remove = remove.clone();
            div()
                .debug_selector(|| "remove-cloud-panel".into())
                .w(rems(17.))
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_size(LABEL_SIZE).child("从 B 站移除这条屏蔽规则？"))
                .child(hint("其他设备也会取消这条规则。", cx))
                .child(
                    action_flow()
                        .justify_end()
                        .child(
                            Button::new("cancel")
                                .debug_selector(|| "cancel-remove".into())
                                .small()
                                .ghost()
                                .label("取消")
                                .on_click(cx.listener(|state, _, window, cx| state.dismiss(window, cx))),
                        )
                        .child(
                            Button::new("remove")
                                .debug_selector(|| "confirm-remove".into())
                                .small()
                                .danger()
                                .label("移除")
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    remove(cx);
                                })),
                        ),
                )
        });
    div().flex_none().mr_1().child(popover)
}

fn placeholder(kind: Option<RuleKind>) -> &'static str {
    match kind {
        Some(RuleKind::User) => "搜索用户哈希…",
        Some(RuleKind::Regex) => "搜索正则表达式，按 Enter 添加到 B 站…",
        _ => "搜索关键词，按 Enter 添加到 B 站…",
    }
}

impl RuleList {
    fn new(source: Arc<CloudRules>, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(None)));
        let events = cx.subscribe(&search, |view, _, event, cx| {
            let Some(list) = &mut view.danmaku_rule_editor.cloud else {
                return;
            };
            match event {
                InputEvent::Change => {
                    list.filter(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: false, shift: false } => list.add(cx),
                _ => {}
            }
        });
        Self {
            source,
            kind: None,
            search,
            _events: events,
            matches: Vec::new(),
            duplicate: false,
            clear_after_add: false,
            layout: RefCell::default(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn can_add(&self, cx: &App) -> bool {
        let input = self.search.read(cx);
        let sync = cx.global::<RuleSync>();
        self.kind != Some(RuleKind::User)
            && !input.is_composing()
            && !input.value().trim().is_empty()
            && !self.duplicate
            && !sync.loading()
            && sync.pending.is_none()
    }

    fn add(&mut self, cx: &mut App) {
        if !self.can_add(cx) {
            return;
        }
        let text = self.search.read(cx).value().trim().to_owned();
        let change = if self.kind == Some(RuleKind::Regex) {
            RuleChange::AddRegex(text)
        } else {
            RuleChange::AddKeyword(text)
        };
        self.clear_after_add = RuleSync::change(&self.source, change, cx);
    }

    fn filter(&mut self, cx: &App) {
        self.clear_after_add = false;
        self.scroll = UniformListScrollHandle::new();
        self.rebuild_matches(cx);
    }

    fn replace_source(
        &mut self,
        source: Arc<CloudRules>,
        clear: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let changed = self.source.data.rules != source.data.rules;
        self.source = source;
        if clear {
            self.search.update(cx, |input, cx| input.set_value("", window, cx));
            self.filter(cx);
        } else if changed {
            self.rebuild_matches(cx);
        }
    }

    fn rebuild_matches(&mut self, cx: &App) {
        let query = self.search.read(cx).value();
        self.matches = matching(&self.source.data.rules, self.kind, &query);
        let kind = self.kind.unwrap_or(RuleKind::Keyword);
        self.duplicate = !query.trim().is_empty()
            && kind != RuleKind::User
            && self.matches.iter().any(|&i| {
                let (category, value) = parts(&self.source.data.rules[i].value);
                category == kind && value == query.trim()
            });
        *self.layout.get_mut() = Default::default();
    }

    fn render(&self, width: f32, palette: Palette, scale: f32, cx: &Context<SettingsView>) -> Div {
        let count = self.matches.len();
        let search = inset_input(&self.search, cx)
            .w_full()
            .appearance(false)
            .cleanable(true)
            .accessibility_id("cloud-rule-search")
            .aria_label("搜索已同步规则")
            .prefix(
                Icon::new(IconName::Search)
                    .size(rems(1.))
                    .text_color(gpui_kit::rgb(palette.muted)),
            );
        let mut toolbar = div().flex().items_center().child(search.flex_1().min_w_0());
        if self.kind != Some(RuleKind::User) {
            let sync = cx.global::<RuleSync>();
            let adding = matches!(
                sync.pending.as_deref(),
                Some(RuleChange::AddKeyword(_) | RuleChange::AddRegex(_))
            );
            let label = if self.kind == Some(RuleKind::Regex) {
                "添加正则到 B 站"
            } else {
                "添加关键词到 B 站"
            };
            toolbar = toolbar.child(
                icon_button("add-cloud-rule", IconName::Plus, label)
                    .loading(adding && !cx.reduce_motion())
                    .disabled(!self.can_add(cx))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(list) = &mut view.danmaku_rule_editor.cloud {
                            list.add(cx);
                        }
                    })),
            );
        }
        let panel = div()
            .mx(rems(SECTION_PADDING / 14.))
            .mb(rems(SECTION_PADDING / 14.))
            .flex()
            .flex_col()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(control_border(cx))
            .bg(input_surface(cx))
            .overflow_hidden()
            .child(
                div()
                    .px_1()
                    .py_1()
                    .border_b_1()
                    .border_color(control_border(cx))
                    .child(toolbar),
            );
        if count == 0 {
            let message = if self.search.read(cx).value().trim().is_empty() {
                "该分类暂无规则"
            } else {
                "没有匹配的规则"
            };
            return panel.child(row_inset().flex().justify_center().child(hint(message, cx)));
        }
        let mut layout = self.layout.borrow_mut();
        if layout.0 != width || layout.1.is_empty() {
            *layout = (
                width,
                Rc::new(pack(&self.source.data.rules, &self.matches, width - 2. * LIST_INSET - 4.)),
            );
        }
        let packed = layout.1.clone();
        let count = packed.len();
        let height = ROW_HEIGHT * count.min(MAX_ROWS) as f32 * scale;
        let source = self.source.clone();
        let rows = uniform_list("cloud-rule-rows", count, move |range, _, cx| {
            packed[range]
                .iter()
                .map(|row| {
                    div()
                        .w_full()
                        .h(px(ROW_HEIGHT * scale))
                        .px(rems(LIST_INSET / 14.))
                        .flex()
                        .items_center()
                        .gap(rems(6. / 14.))
                        .children(row.iter().map(|&index| rule_chip(&source, index, palette, cx)))
                })
                .collect()
        })
        .w_full()
        .h(px(height))
        .track_scroll(&self.scroll)
        .when(count > MAX_ROWS, |rows| rows.on_scroll(ui::stop_vertical_scroll_propagation));
        panel.py_1().child(
            div()
                .relative()
                .w_full()
                .h(px(height))
                .child(rows)
                .child(Scrollbar::vertical(&self.scroll).id("cloud-rule-scrollbar")),
        )
    }
}

impl SettingsView {
    pub(crate) fn close_cloud_rules(&mut self) {
        self.danmaku_rule_editor.cloud = None;
    }

    pub(crate) fn cloud_rules_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sync = cx.global::<RuleSync>();
        match &sync.rules {
            Some(source) => {
                if let Some(list) = &mut self.danmaku_rule_editor.cloud {
                    let completed = sync.pending.is_none() && std::mem::take(&mut list.clear_after_add);
                    let clear = completed && sync.write_error.is_none();
                    list.replace_source(source.clone(), clear, window, cx);
                }
            }
            _ => self.close_cloud_rules(),
        }
        cx.notify();
    }

    fn show_cloud_rules(&mut self, kind: Option<RuleKind>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = cx.global::<RuleSync>().rules.clone() else {
            return;
        };
        let list = self
            .danmaku_rule_editor
            .cloud
            .get_or_insert_with(|| RuleList::new(source, window, cx));
        list.search
            .update(cx, |input, cx| input.set_placeholder(placeholder(kind), window, cx));
        list.kind = kind;
        list.filter(cx);
        cx.notify();
    }

    pub(crate) fn cloud_rule_controls(&self, width: f32, palette: Palette, cx: &Context<Self>) -> Div {
        let sync = cx.global::<RuleSync>();
        let enabled = self.settings.danmaku.sync_rules;
        let mut content = div().w_full().flex().flex_col().child(
            SettingRow::new(
                "同步主账号屏蔽规则",
                self.settings_toggle(
                    "sync-danmaku-rules",
                    "同步主账号屏蔽规则",
                    enabled,
                    |s| &mut s.danmaku.sync_rules,
                    cx,
                ),
            )
            .help("此处增删会同步到 B 站主账号，影响其他设备。下方本地规则不会上传。")
            .render(cx),
        );
        if !enabled {
            return content;
        }
        if sync.guest {
            return content.child(row_inset().child(hint("登录主账号后自动同步", cx)));
        }
        let list = self.danmaku_rule_editor.cloud.as_ref();
        let expanded = list.is_some();
        let mut row = row_inset()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(control_border(cx));
        if let Some(source) = &sync.rules {
            let [words, patterns, users] = source.counts;
            let count = source.data.rules.len();
            let categories = [
                (None, "全部", count),
                (Some(RuleKind::Keyword), "关键词", words),
                (Some(RuleKind::Regex), "正则", patterns),
                (Some(RuleKind::User), "用户", users),
            ];
            if let Some(list) = list {
                row = row.child(segmented_control(
                    "cloud-rule-kind",
                    categories.map(|(_, label, total)| format!("{label} {total}")),
                    categories.iter().position(|(kind, _, _)| *kind == list.kind),
                    false,
                    cx.listener(move |view, &index: &usize, window, cx| {
                        view.show_cloud_rules(categories[index].0, window, cx);
                    }),
                    cx,
                ));
            } else if count == 0 {
                row = row.child(hint("主账号暂无屏蔽规则", cx));
            } else {
                let summary = categories[1..]
                    .iter()
                    .filter(|(_, _, total)| *total > 0)
                    .map(|(_, label, total)| format!("{label} {total}"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                row = row.child(
                    Button::new("cloud-rule-summary")
                        .small()
                        .ghost()
                        .px_0()
                        .aria_expanded(false)
                        .accessibility_label(format!("展开已同步的 {count} 条规则"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(LABEL_SIZE)
                                .child(format!("已同步 {count} 条"))
                                .child(hint(summary, cx)),
                        )
                        .on_click(
                            cx.listener(|view, _, window, cx| view.show_cloud_rules(None, window, cx)),
                        ),
                );
            }
        }
        let status = if let Some(error) = sync.write_error {
            format!("修改失败 · {error}")
        } else if sync.pending.is_some() {
            "正在更新 B 站规则…".into()
        } else if let Some(error) = sync.error {
            if sync
                .rules
                .as_ref()
                .is_some_and(|source| source.data.valid_for.is_zero())
            {
                "已修改，未能刷新列表，请重新同步".into()
            } else if sync.rules.is_some() {
                format!("同步失败 · {error} · 沿用上次规则")
            } else {
                format!("同步失败 · {error}")
            }
        } else if let Some(source) = &sync.rules {
            let time = chrono::DateTime::<chrono::Local>::from(source.data.synced_at);
            let mut status = format!("上次同步 {}", time.format("%m-%d %H:%M"));
            if !source.unsupported.is_empty() {
                status.push_str(&format!(" · {} 条正则不兼容", source.unsupported.len()));
            }
            status
        } else {
            String::new()
        };
        let refresh = Button::new("refresh-cloud-rules")
            .ghost()
            .small()
            .icon(IconName::RefreshCw)
            .loading(sync.loading() && !cx.reduce_motion())
            .disabled(sync.loading() || sync.pending.is_some())
            .label(if sync.loading() { "同步中…" } else { "同步" })
            .on_click(|_, _, cx| RuleSync::refresh(cx));
        let actions = action_flow()
            .ml_auto()
            .gap_1()
            .child(hint(status, cx))
            .child(refresh)
            .when(sync.rules.is_some(), |actions| {
                actions.child(
                    icon_button(
                        "show-cloud-rules",
                        ui::settings::disclosure_icon(expanded),
                        if expanded {
                            "收起规则"
                        } else {
                            "展开全部规则"
                        },
                    )
                    .aria_expanded(expanded)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.danmaku_rule_editor.cloud.is_some() {
                            view.close_cloud_rules();
                            cx.notify();
                        } else {
                            view.show_cloud_rules(None, window, cx);
                        }
                    })),
                )
            });
        row = row.child(actions);
        content = content.child(row);
        if let Some(list) = list {
            content = content.child(list.render(width, palette, self.settings.scale(), cx));
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::danmaku::UserHash;

    #[test]
    fn short_rules_share_rows_and_long_patterns_keep_their_own_line() {
        let rules = [
            BlockRule::Keyword("1".into()),
            BlockRule::Keyword("迷".into()),
            BlockRule::Regex("^a".into()),
            BlockRule::Regex("^b".into()),
            BlockRule::User(UserHash::new(42)),
            BlockRule::User(UserHash::new(43)),
        ]
        .map(|value| AccountRule { id: None, value });
        let matches = matching(&rules, None, "");
        assert_eq!(pack(&rules, &matches, 300.), vec![vec![0, 1], vec![2], vec![3], vec![4, 5]]);
        assert_eq!(pack(&rules, &matches, 30.).len(), rules.len());
    }

    #[test]
    fn search_intersects_category_and_preserves_sync_order() {
        let rules = [
            BlockRule::Keyword("前方剧透".into()),
            BlockRule::User(UserHash::new(0xabcdef12)),
            BlockRule::Regex("^剧透".into()),
        ]
        .map(|value| AccountRule { id: None, value });
        assert_eq!(matching(&rules, None, " 剧透 "), [0, 2]);
        assert_eq!(matching(&rules, Some(RuleKind::Keyword), "剧透"), [0]);
        assert_eq!(matching(&rules, Some(RuleKind::Regex), "^"), [2]);
        assert_eq!(matching(&rules, Some(RuleKind::User), "ABCDEF"), [1]);
        assert!(matching(&rules, Some(RuleKind::User), "剧透").is_empty());
        assert_eq!(matching(&rules, None, ""), [0, 1, 2]);
    }
}

#[cfg(all(test, debug_assertions))]
mod interaction_tests {
    use super::*;
    use gpui_kit::{TestAppContext, TestDispatcher, component::Root};
    use std::{cell::Cell, num::NonZeroU64};

    #[test]
    fn cloud_updates_keep_the_scroll_position_and_clear_only_submitted_searches() {
        use app_core::danmaku::BlockRules;
        use std::time::{Duration, SystemTime};

        let source = |count: usize| {
            Arc::new(CloudRules {
                data: BlockRules {
                    owner: NonZeroU64::MIN,
                    rules: (0..count)
                        .map(|i| AccountRule {
                            id: NonZeroU64::new(i as u64 + 1),
                            value: BlockRule::Keyword(format!("词{i}")),
                        })
                        .collect(),
                    synced_at: SystemTime::now(),
                    valid_for: Duration::ZERO,
                },
                matcher: Default::default(),
                unsupported: Default::default(),
                counts: [count, 0, 0],
            })
        };
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        app.add_empty_window().update(|window, cx| {
            let search = cx.new(|cx| InputState::new(window, cx));
            let mut list = RuleList {
                source: source(200),
                kind: None,
                _events: cx.subscribe(&search, |_, _: &InputEvent, _| {}),
                search,
                matches: Vec::new(),
                duplicate: false,
                clear_after_add: false,
                layout: RefCell::default(),
                scroll: UniformListScrollHandle::new(),
            };
            let offset = gpui_kit::point(px(0.), px(-124.));
            list.scroll.0.borrow().base_handle.set_offset(offset);
            list.replace_source(source(199), false, window, cx);
            assert_eq!(list.scroll.0.borrow().base_handle.offset(), offset);
            assert_eq!(list.matches.len(), 199);
            list.search.update(cx, |input, cx| input.set_value("词199", window, cx));
            list.filter(cx);
            list.replace_source(source(200), true, window, cx);
            assert!(list.search.read(cx).value().is_empty());
            assert_eq!(list.matches.len(), 200);
            list.clear_after_add = true;
            list.search
                .update(cx, |input, cx| input.set_value("下一条", window, cx));
            list.filter(cx);
            assert!(!list.clear_after_add);
        });
    }

    struct Removal(Rc<Cell<usize>>);

    impl Render for Removal {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().p_4().flex().gap(px(260.)).children([1, 2].map(|id| {
                let calls = self.0.clone();
                div().group("cloud-chip").child(remove_button(
                    NonZeroU64::new(id).unwrap(),
                    "剧透".into(),
                    cx,
                    move |_| calls.set(calls.get() + 1),
                ))
            }))
        }
    }

    #[test]
    fn removing_a_cloud_rule_requires_explicit_confirmation() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let calls = Rc::new(Cell::new(0));
        let view = app.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            cx.set_global(RuleSync::default());
            cx.new(|_| Removal(calls.clone()))
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(view, window, cx));
        cx.run_until_parked();
        for (trigger, action) in [
            ("remove-cloud-rule-1", "cancel-remove"),
            ("remove-cloud-rule-2", "confirm-remove"),
        ] {
            let point = cx.debug_bounds(trigger).unwrap().center();
            cx.simulate_click(point, Default::default());
            cx.run_until_parked();
            assert_eq!(calls.get(), 0);
            let panel = cx.debug_bounds("remove-cloud-panel").unwrap();
            assert!(panel.left() >= px(0.));
            if trigger == "remove-cloud-rule-2" {
                assert!((panel.center().x - point.x).abs() <= px(1.));
            }
            let point = cx.debug_bounds(action).unwrap().center();
            cx.simulate_click(point, Default::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds("confirm-remove").is_none());
        }
        assert_eq!(calls.get(), 1);
    }
}
