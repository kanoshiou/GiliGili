use std::{borrow::Cow, cell::RefCell, rc::Rc, sync::Arc};

use app_core::danmaku::{BlockRule, RuleChange};
use crate::CurrentSettings;
use gpui_kit::{
    WeakEntity, Anchor, App, ClipboardItem, Context, Div, Entity, Subscription, UniformListScrollHandle,
    Window,
    assets::IconName,
    base::input::{InputEvent, InputState},
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
        popover::Popover,
        scroll::Scrollbar,
    },
    div,
    prelude::*,
    px, rems, uniform_list,
};
use ui_core::danmaku::{CloudRules, RuleSync};

use super::{RULE_KINDS, RuleKind, SettingsView, Rule, parse_rule};
use crate::ui::{
    self, Palette,
    page::icon_button,
    settings::{
        CONTROL_RADIUS, LABEL_SIZE, SECTION_PADDING, SettingRow, action_flow, control_border, hint,
        inset_input, input_surface, segmented_control, row_inset,
    },
};

pub(super) struct RuleList {
    source: Source,
    kind: Option<RuleKind>,
    search: Entity<InputState>,
    _events: Subscription,
    counts: [usize; 3],
    matches: Vec<usize>,
    duplicate: bool,
    clear_after_add: bool,
    layout: RefCell<(f32, Rc<Vec<Row>>)>,
    scroll: UniformListScrollHandle,
}

#[derive(Clone)]
enum Source {
    Local(Rc<Vec<Rule>>),
    Cloud(Arc<CloudRules>),
}

impl Source {
    fn local(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    fn len(&self) -> usize {
        match self {
            Self::Local(rules) => rules.len(),
            Self::Cloud(source) => source.data.rules.len(),
        }
    }

    fn parts(&self, index: usize) -> (RuleKind, Cow<'_, str>) {
        match self {
            Self::Local(rules) => super::rule_parts(&rules[index]),
            Self::Cloud(source) => match &source.data.rules[index].value {
                BlockRule::Keyword(text) => (RuleKind::Keyword, text.into()),
                BlockRule::Regex(text) => (RuleKind::Regex, text.into()),
                BlockRule::User(hash) => (RuleKind::User, hash.to_string().into()),
            },
        }
    }

    fn counts(&self) -> [usize; 3] {
        match self {
            Self::Cloud(source) => source.counts,
            Self::Local(rules) => {
                let mut counts = [0; 3];
                for rule in rules.iter() {
                    counts[match rule {
                        Rule::Keyword(_) => 0,
                        Rule::Regex(_) => 1,
                        Rule::User(_) => 2,
                    }] += 1;
                }
                counts
            }
        }
    }

    fn remove_message(&self, index: usize, cx: &App) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Local(_) => ("移除本地屏蔽规则？", None),
            Self::Cloud(source) => {
                let local = source.local_rule(index);
                let also = cx.global::<CurrentSettings>().0.danmaku.rules.iter().any(|rule| {
                    if let (Rule::User(uid), BlockRule::User(hash)) =
                        (rule, &source.data.rules[index].value)
                    {
                        return app_core::danmaku::UserHash::from_uid(*uid) == *hash;
                    }
                    local.as_ref() == Some(rule)
                });
                (
                    "从 B 站移除这条屏蔽规则？",
                    Some(if also {
                        "其他设备也会取消这条规则，本地仍会屏蔽。"
                    } else {
                        "其他设备也会取消这条规则。"
                    }),
                )
            }
        }
    }

    fn remove(&self, index: usize, view: &WeakEntity<SettingsView>, window: &mut Window, cx: &mut App) {
        match self {
            Self::Local(rules) => {
                let _ = view
                    .update(cx, |view, cx| view.remove_danmaku_rule(index, &rules[index], window, cx));
            }
            Self::Cloud(source) => {
                if let Some(id) = source.data.rules[index].id {
                    RuleSync::change(source, RuleChange::Remove(id), cx);
                }
            }
        }
    }
}

fn matching(rules: &Source, kind: Option<RuleKind>, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    (0..rules.len())
        .filter(|&index| {
            let (category, text) = rules.parts(index);
            kind.is_none_or(|selected| selected == category)
                && (query.is_empty() || text.to_lowercase().contains(&query))
        })
        .collect()
}

const ROW_HEIGHT: f32 = 31.;
const MAX_ROWS: usize = 12;
const LIST_INSET: f32 = 10.;

type Row = Vec<usize>;

fn pack(rules: &Source, matches: &[usize], width: f32) -> Vec<Row> {
    let mut rows = Vec::new();
    for kind in RULE_KINDS {
        let mut row = Vec::new();
        let mut available = width;
        for &index in matches {
            let (category, text) = rules.parts(index);
            if category != kind {
                continue;
            }
            let size = match kind {
                RuleKind::Keyword => {
                    text.chars().map(|c| if c.is_ascii() { 8. } else { 14. }).sum::<f32>() + 41.
                }
                RuleKind::User => (text.len() as f32 * 8. + 66.).max(131.),
                RuleKind::Regex => width,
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

fn rule_chip(
    source: &Source,
    index: usize,
    palette: Palette,
    view: &WeakEntity<SettingsView>,
    cx: &App,
) -> impl IntoElement + use<> {
    let (kind, text) = source.parts(index);
    let text = text.into_owned();
    let unsupported = matches!(source, Source::Cloud(source) if source.unsupported.contains(&index));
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
    let id = match source {
        Source::Local(_) => std::num::NonZeroU64::new(index as u64 + 1),
        Source::Cloud(source) => source.data.rules[index].id,
    };
    let sync = cx.global::<RuleSync>();
    let blocked = !source.local() && (sync.loading() || sync.pending.is_some());
    let chip = if let Some(id) = id {
        let owner = view.clone();
        let target = source.clone();
        let info = source.clone();
        chip.child(remove_button(
            id,
            label.clone(),
            source.local(),
            move |cx| info.remove_message(index, cx),
            cx,
            move |window, cx| {
                target.remove(index, &owner, window, cx);
            },
        ))
    } else {
        chip
    };
    let owner = view.clone();
    let source = source.clone();
    chip.id(("rule-menu", index)).context_menu(move |menu, _, cx| {
        let text = label.clone();
        let mut menu =
            menu.item(PopupMenuItem::new("复制内容").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
            }));
        let sync = cx.global::<RuleSync>();
        match &source {
            Source::Local(rules) => {
                let edit = owner.clone();
                let original = rules[index].clone();
                menu = menu.item(PopupMenuItem::new("编辑规则").on_click(move |_, window, cx| {
                    let _ =
                        edit.update(cx, |view, cx| view.open_danmaku_rule(index, &original, window, cx));
                }));
                if kind != RuleKind::User {
                    let cloud = sync.rules.clone();
                    let duplicate = cloud.as_ref().is_some_and(|c| c.contains(&rules[index]));
                    let action = if duplicate {
                        "已在 B 站屏蔽"
                    } else {
                        "添加到 B 站屏蔽"
                    };
                    let change = CloudRules::copy_change(&rules[index]);
                    menu = menu.item(
                        PopupMenuItem::new(action)
                            .disabled(
                                duplicate
                                    || change.is_none()
                                    || cloud.is_none()
                                    || sync.loading()
                                    || sync.pending.is_some(),
                            )
                            .on_click(move |_, _, cx| {
                                if let (Some(cloud), Some(change)) = (&cloud, &change) {
                                    RuleSync::change(cloud, change.clone(), cx);
                                }
                            }),
                    );
                }
            }
            Source::Cloud(cloud) => {
                if let Some(rule) = cloud.local_rule(index) {
                    let duplicate = cx.global::<CurrentSettings>().0.danmaku.rules.contains(&rule);
                    let view = owner.clone();
                    let current = cloud.clone();
                    menu = menu.item(
                        PopupMenuItem::new(if duplicate {
                            "已在本地屏蔽"
                        } else {
                            "添加到本地屏蔽"
                        })
                        .disabled(duplicate)
                        .on_click(move |_, window, cx| {
                            if !cx
                                .global::<RuleSync>()
                                .rules
                                .as_ref()
                                .is_some_and(|c| Arc::ptr_eq(c, &current))
                            {
                                return;
                            }
                            let _ = view.update(cx, |view, cx| {
                                if let Err(error) = view.add_local_rule(rule.clone(), window, cx) {
                                    view.rule_error(error, cx);
                                }
                            });
                        }),
                    );
                }
            }
        }
        let target = source.clone();
        let view = owner.clone();
        menu.separator().item(
            PopupMenuItem::new(if source.local() {
                "从本地移除"
            } else {
                "从 B 站移除"
            })
            .danger()
            .disabled(id.is_none() || blocked)
            .on_click(move |_, window, cx| {
                let (title, detail) = target.remove_message(index, cx);
                let response = ui::confirm(
                    window,
                    cx,
                    title,
                    detail.map(Into::into),
                    ui::ConfirmAction::Danger("移除"),
                );
                let target = target.clone();
                let view = view.clone();
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    if response.recv().await == Ok(true) {
                        let _ =
                            handle.update(cx, |_, window, cx| target.remove(index, &view, window, cx));
                    }
                })
                .detach();
            }),
        )
    })
}

fn remove_button(
    id: std::num::NonZeroU64,
    label: String,
    local: bool,
    message: impl Fn(&App) -> (&'static str, Option<&'static str>) + 'static,
    cx: &App,
    remove: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Div {
    let sync = cx.global::<RuleSync>();
    let blocked = !local && (sync.loading() || sync.pending.is_some());
    let removing = !local && sync.pending.as_deref() == Some(&RuleChange::Remove(id));
    let action = if local {
        "从本地移除"
    } else {
        "从 B 站移除"
    };
    let trigger = Button::new(("remove-cloud-rule", id.get()))
        .ghost()
        .small()
        .debug_selector(move || format!("remove-cloud-rule-{id}"))
        .tooltip(action)
        .accessibility_label(format!("{action} {label}"))
        .w(rems(18. / 14.))
        .h(rems(20. / 14.))
        .px_0()
        .disabled(blocked)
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
            let (title, detail) = message(cx);
            div()
                .debug_selector(|| "remove-cloud-panel".into())
                .w(rems(17.))
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_size(LABEL_SIZE).child(title))
                .when_some(detail, |panel, text| panel.child(hint(text, cx)))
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
                                    remove(window, cx);
                                })),
                        ),
                )
        });
    div().flex_none().mr_1().child(popover)
}

fn placeholder(local: bool, kind: Option<RuleKind>) -> &'static str {
    match kind {
        Some(RuleKind::User) if local => "搜索 UID，按 Enter 添加到本地…",
        Some(RuleKind::Regex) if local => "搜索正则表达式，按 Enter 添加到本地…",
        _ if local => "搜索关键词，按 Enter 添加到本地…",
        Some(RuleKind::User) => "搜索用户哈希…",
        Some(RuleKind::Regex) => "搜索正则表达式，按 Enter 添加到 B 站…",
        _ => "搜索关键词，按 Enter 添加到 B 站…",
    }
}

impl RuleList {
    fn new(source: Source, window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(source.local(), None)));
        let events = cx.subscribe_in(&search, window, |view, input, event, window, cx| {
            let editor = &mut view.danmaku_rule_editor;
            let Some(list) = editor.list_mut() else { return };
            if *input != list.search {
                return;
            }
            match event {
                InputEvent::Change => {
                    list.filter(cx);
                    editor.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: false, shift: false } => {
                    view.submit_rule(window, cx)
                }
                _ => {}
            }
        });
        Self {
            counts: source.counts(),
            matches: (0..source.len()).collect(),
            source,
            kind: None,
            search,
            _events: events,
            duplicate: false,
            clear_after_add: false,
            layout: RefCell::default(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn can_add(&self, cx: &App) -> bool {
        let input = self.search.read(cx);
        let sync = cx.global::<RuleSync>();
        !input.is_composing()
            && !input.value().trim().is_empty()
            && !self.duplicate
            && (self.source.local()
                || (self.kind != Some(RuleKind::User) && !sync.loading() && sync.pending.is_none()))
    }

    fn filter(&mut self, cx: &App) {
        self.clear_after_add = false;
        self.scroll = UniformListScrollHandle::new();
        self.rebuild_matches(cx);
    }

    fn replace_source(&mut self, source: Source, clear: bool, window: &mut Window, cx: &mut App) {
        let changed = match (&self.source, &source) {
            (Source::Local(a), Source::Local(b)) => a != b,
            (Source::Cloud(a), Source::Cloud(b)) => a.data.rules != b.data.rules,
            _ => true,
        };
        if changed {
            self.counts = source.counts();
        }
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
        self.matches = matching(&self.source, self.kind, &query);
        let kind = self.kind.unwrap_or(RuleKind::Keyword);
        self.duplicate = !query.trim().is_empty()
            && self.matches.iter().any(|&i| {
                let (category, value) = self.source.parts(i);
                category == kind && value == query.trim()
            });
        *self.layout.get_mut() = Default::default();
    }

    fn render(
        &self,
        width: f32,
        palette: Palette,
        view: &SettingsView,
        cx: &Context<SettingsView>,
    ) -> Div {
        let scale = view.settings.scale();
        let count = self.matches.len();
        let search = inset_input(&self.search, cx)
            .w_full()
            .appearance(false)
            .cleanable(true)
            .accessibility_id(if self.source.local() {
                "local-rule-search"
            } else {
                "cloud-rule-search"
            })
            .aria_label(if self.source.local() {
                "搜索本地规则"
            } else {
                "搜索已同步规则"
            })
            .prefix(
                Icon::new(IconName::Search)
                    .size(rems(1.))
                    .text_color(gpui_kit::rgb(palette.muted)),
            );
        let mut toolbar = div().flex().items_center().child(search.flex_1().min_w_0());
        if self.source.local() || self.kind != Some(RuleKind::User) {
            let sync = cx.global::<RuleSync>();
            let adding = !self.source.local()
                && matches!(
                    sync.pending.as_deref(),
                    Some(RuleChange::AddKeyword(_) | RuleChange::AddRegex(_))
                );
            let label = if self.source.local() {
                "添加到本地"
            } else if self.kind == Some(RuleKind::Regex) {
                "添加正则到 B 站"
            } else {
                "添加关键词到 B 站"
            };
            toolbar = toolbar.child(
                icon_button(
                    if self.source.local() {
                        "add-local-rule"
                    } else {
                        "add-cloud-rule"
                    },
                    IconName::Plus,
                    label,
                )
                .loading(adding && !cx.reduce_motion())
                .disabled(!self.can_add(cx))
                .on_click(cx.listener(|view, _, window, cx| {
                    view.submit_rule(window, cx);
                })),
            );
        }
        if self.source.local()
            && let Some(edit) = &view.danmaku_rule_editor.edit
        {
            toolbar = div().child(view.local_rule_edit(edit, cx));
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
                Rc::new(pack(&self.source, &self.matches, width - 2. * LIST_INSET - 4.)),
            );
        }
        let packed = layout.1.clone();
        let count = packed.len();
        let height = ROW_HEIGHT * count.min(MAX_ROWS) as f32 * scale;
        let source = self.source.clone();
        let view = cx.weak_entity();
        let list_id = if source.local() {
            "local-rule-rows"
        } else {
            "cloud-rule-rows"
        };
        let rows = uniform_list(list_id, count, move |range, _, cx| {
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
                        .children(row.iter().map(|&index| rule_chip(&source, index, palette, &view, cx)))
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
    pub(crate) fn sync_rule_lists(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active.as_ref().and_then(|visit| visit.detail.get());
        if active != Some(crate::SettingsDetail::DanmakuRules) {
            self.danmaku_rule_editor = Default::default();
            cx.notify();
            return;
        }
        let editor = &mut self.danmaku_rule_editor;
        let local = &self.settings.danmaku.rules;
        match &mut editor.local {
            Some(list) => {
                if !matches!(&list.source, Source::Local(rules) if rules.as_ref() == local) {
                    list.replace_source(Source::Local(Rc::new(local.clone())), false, window, cx);
                }
            }
            None => {
                editor.local = Some(RuleList::new(Source::Local(Rc::new(local.clone())), window, cx))
            }
        }
        let sync = cx.global::<RuleSync>();
        if !self.settings.danmaku.sync_rules || sync.guest {
            editor.use_local = true;
        }
        if let Some(source) = &sync.rules {
            let source = Source::Cloud(source.clone());
            if let Some(list) = &mut editor.cloud {
                let completed = sync.pending.is_none() && std::mem::take(&mut list.clear_after_add);
                list.replace_source(source, completed && sync.write_error.is_none(), window, cx);
            } else {
                editor.cloud = Some(RuleList::new(source, window, cx));
            }
        } else {
            editor.cloud = None;
        }
        cx.notify();
    }

    fn submit_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.danmaku_rule_editor.list_mut() else {
            return;
        };
        if !list.can_add(cx) {
            return;
        }
        let text = list.search.read(cx).value().trim().to_owned();
        let kind = list.kind.unwrap_or(RuleKind::Keyword);
        if let Source::Cloud(source) = &list.source {
            let change = if kind == RuleKind::Regex {
                RuleChange::AddRegex(text)
            } else {
                RuleChange::AddKeyword(text)
            };
            list.clear_after_add = RuleSync::change(source, change, cx);
            return;
        }
        let result = parse_rule(kind, &text).and_then(|rule| self.add_local_rule(rule, window, cx));
        if let Err(error) = result {
            self.rule_error(error, cx);
        } else if let Some(list) = &mut self.danmaku_rule_editor.local {
            list.search.update(cx, |input, cx| input.set_value("", window, cx));
            list.filter(cx);
        }
    }

    fn select_rule_kind(&mut self, kind: Option<RuleKind>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.danmaku_rule_editor.list_mut() else {
            return;
        };
        if list.kind == kind {
            return;
        }
        list.search.update(cx, |input, cx| {
            input.set_placeholder(placeholder(list.source.local(), kind), window, cx)
        });
        list.kind = kind;
        list.filter(cx);
        cx.notify();
    }

    pub(crate) fn rule_controls(&self, width: f32, palette: Palette, cx: &Context<Self>) -> Div {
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
            .help("B 站规则跟随主账号，增删影响其他设备。本地规则对本机所有账号生效，只有手动添加到 B 站才会上传。")
            .render(cx),
        );
        let editor = &self.danmaku_rule_editor;
        let list = editor.list();
        let cloud_count = sync
            .rules
            .as_ref()
            .map_or_else(|| "B 站".to_string(), |source| format!("B 站 {}", source.data.rules.len()));
        let local_count = self.settings.danmaku.rules.len();
        let sources = segmented_control(
            "rule-source",
            [cloud_count, format!("本地 {local_count}")],
            Some(usize::from(editor.use_local)),
            false,
            cx.listener(|view, &index: &usize, _, cx| {
                if view.danmaku_rule_editor.use_local != (index == 1) {
                    view.danmaku_rule_editor.use_local = index == 1;
                    view.danmaku_rule_editor.error = None;
                    cx.notify();
                }
            }),
            cx,
        );
        let mut row = row_inset()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(control_border(cx))
            .when(enabled && !sync.guest, |row| row.child(sources))
            .when(!enabled || sync.guest, |row| row.child(format!("本地 {local_count} 条")));
        let status = if !enabled {
            "开启主账号同步后可管理 B 站规则".into()
        } else if sync.guest {
            "登录主账号后自动同步".into()
        } else if editor.use_local && sync.pending.is_none() && sync.write_error.is_none() {
            "适用于本机所有账号".into()
        } else if let Some(error) = sync.write_error {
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
            .when(!editor.use_local && enabled && !sync.guest, |actions| actions.child(refresh));
        row = row.child(actions);
        content = content.child(row);
        if let Some(list) = list {
            let [words, patterns, users] = list.source.counts();
            let categories = [
                (None, "全部", list.source.len()),
                (Some(RuleKind::Keyword), "关键词", words),
                (Some(RuleKind::Regex), "正则", patterns),
                (Some(RuleKind::User), if list.source.local() { "UID" } else { "用户" }, users),
            ];
            let tabs = segmented_control(
                "rule-kind",
                categories.map(|(_, label, total)| format!("{label} {total}")),
                categories.iter().position(|(kind, _, _)| *kind == list.kind),
                false,
                cx.listener(move |view, &index: &usize, window, cx| {
                    view.select_rule_kind(categories[index].0, window, cx);
                }),
                cx,
            );
            content = content
                .child(
                    row_inset()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(tabs)
                        .when_some(editor.error.clone(), |row, error| {
                            row.child(hint(error, cx).text_color(gpui_kit::rgb(palette.danger.ink)))
                        }),
                )
                .child(list.render(width, palette, self, cx));
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(rules: Vec<Rule>) -> Source {
        Source::Local(Rc::new(rules))
    }

    #[test]
    fn only_cloud_removal_explains_cross_device_effects() {
        use app_core::danmaku::{AccountRule, BlockRules};
        use std::{
            num::NonZeroU64,
            time::{Duration, SystemTime},
        };
        let app = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        app.update(|cx| {
            let mut settings = super::super::Settings::default();
            settings.danmaku.rules = vec![Rule::Keyword("1".into()), Rule::Keyword("只在本地".into())];
            let local = sample(settings.danmaku.rules.clone());
            cx.set_global(CurrentSettings(settings));
            let cloud = Arc::new(CloudRules {
                data: BlockRules {
                    owner: NonZeroU64::MIN,
                    rules: vec![AccountRule {
                        id: Some(NonZeroU64::MIN),
                        value: BlockRule::Keyword("1".into()),
                    }],
                    synced_at: SystemTime::now(),
                    valid_for: Duration::from_hours(1),
                },
                matcher: ui_core::danmaku::Matcher::local(&[Rule::Keyword("1".into())], None),
                unsupported: Default::default(),
                counts: [1, 0, 0],
            });
            assert!(
                Source::Cloud(cloud)
                    .remove_message(0, cx)
                    .1
                    .is_some_and(|text| text.contains("本地仍会屏蔽"))
            );
            assert!(local.remove_message(0, cx).1.is_none());
            assert!(local.remove_message(1, cx).1.is_none());
        });
    }

    #[test]
    fn short_rules_share_rows_and_long_patterns_keep_their_own_line() {
        let rules = sample(vec![
            Rule::Keyword("1".into()),
            Rule::Keyword("迷".into()),
            Rule::Regex("^a".into()),
            Rule::Regex("^b".into()),
            Rule::User(std::num::NonZeroU64::new(42).unwrap()),
            Rule::User(std::num::NonZeroU64::new(43).unwrap()),
        ]);
        let matches = matching(&rules, None, "");
        assert_eq!(pack(&rules, &matches, 300.), vec![vec![0, 1], vec![2], vec![3], vec![4, 5]]);
        assert_eq!(pack(&rules, &matches, 30.).len(), rules.len());
    }

    #[test]
    fn search_intersects_category_and_preserves_sync_order() {
        let rules = sample(vec![
            Rule::Keyword("前方剧透".into()),
            Rule::User(std::num::NonZeroU64::new(123456).unwrap()),
            Rule::Regex("^剧透".into()),
        ]);
        assert_eq!(matching(&rules, None, " 剧透 "), [0, 2]);
        assert_eq!(matching(&rules, Some(RuleKind::Keyword), "剧透"), [0]);
        assert_eq!(matching(&rules, Some(RuleKind::Regex), "^"), [2]);
        assert_eq!(matching(&rules, Some(RuleKind::User), "1234"), [1]);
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
        use app_core::danmaku::{AccountRule, BlockRules};
        use std::time::{Duration, SystemTime};

        let source = |count: usize| {
            Source::Cloud(Arc::new(CloudRules {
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
            }))
        };
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        app.add_empty_window().update(|window, cx| {
            let search = cx.new(|cx| InputState::new(window, cx));
            let mut list = RuleList {
                counts: [200, 0, 0],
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
            div().p_4().flex().gap(px(260.)).children(
                [NonZeroU64::MIN, NonZeroU64::MIN.saturating_add(1)].map(|id| {
                    let calls = self.0.clone();
                    div().group("cloud-chip").child(remove_button(
                        id,
                        "剧透".into(),
                        false,
                        |_| ("移除规则？", Some("其他设备也会取消这条规则。")),
                        cx,
                        move |_, _| calls.set(calls.get() + 1),
                    ))
                }),
            )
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
