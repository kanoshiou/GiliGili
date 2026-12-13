use app_core::{
    RequestError,
    accounts::{LoginTarget, Purpose},
    messages::{
        KeywordInputError, MessageAudience, MessageAudienceSetting, MessageKeywords, MessagePreference,
        MessageToggle, MessagesClient, NoticeKind,
    },
};
use gpui_kit::{
    Context, Div, Entity, IntoElement, Subscription, Task, Window,
    base::input::{InputEvent, InputState},
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputGroup, InputGroupAddon, InputGroupAddonAlignment, InputGroupButton},
    },
    div,
    prelude::*,
};

use super::{
    SettingsView,
    controls::{divided_rows, toggle_chip, toggle_group},
};

use ui_core::snapshot::Load;
use ui_core::accounts::AccountChanges;
use crate::{
    account_view::{login_button, offer_login},
    preferences::message_badge::BadgeSource,
    ui::{
        Palette,
        settings::{
            input_surface, CONTROL_HEIGHT, CONTROL_RADIUS, SECTION_GAP, RowLayout, SettingRow,
            control_border, hint, row_inset, section, settings_switch,
        },
    },
};

use super::{controls::segmented_control, keywords::keyword_chip};

const AUDIENCES: [(MessageAudience, &str); 3] = [
    (MessageAudience::Everyone, "所有人"),
    (MessageAudience::Followed, "关注的人"),
    (MessageAudience::Nobody, "不提醒"),
];

pub(super) const UNREAD_BADGES: &str = "未读红点标记";
pub(super) const HIDE_LIKES: &str = "隐藏「收到的赞」入口";
const ACCOUNT_SETTINGS: &str = "互动提醒与私信拦截";
const INTERACTION_REMINDERS: &str = "互动提醒";
const DIRECT_MESSAGES: &str = "私信与拦截";
const KEYWORDS: &str = "消息屏蔽词";

#[cfg(target_os = "linux")]
pub(super) const NOTIFICATION_PREVIEW: &str = "预览消息正文";

const PRIVATE_ALERTS: (MessageToggle, &str, &str) = (MessageToggle::PrivateAlerts, "私信提醒", "");
const LIKE_ALERTS: (MessageToggle, &str, &str) = (MessageToggle::LikeAlerts, "点赞提醒", "");
const AUDIENCE_REMINDERS: [(MessageAudienceSetting, NoticeKind, &str); 2] = [
    (MessageAudienceSetting::Reply, NoticeKind::Reply, "接收谁的评论消息提醒"),
    (MessageAudienceSetting::Mention, NoticeKind::Mention, "接收谁的提及消息提醒"),
];
const INBOX_TOGGLES: [(MessageToggle, &str, &str); 5] = [
    (
        MessageToggle::InterceptSuspicious,
        "疑似不良消息拦截",
        "将疑似不良消息移至单独的列表",
    ),
    (MessageToggle::ReceiveGroup, "接收应援团消息", ""),
    (MessageToggle::FoldGroup, "收起应援团消息", "将应援团消息折叠到我的应援团"),
    (MessageToggle::ReceiveUnfollowed, "接收未关注人消息", ""),
    (
        MessageToggle::FoldUnfollowed,
        "折叠未关注人消息",
        "在单独的分组中查看未关注人消息",
    ),
];

pub(crate) struct MessageSettings {
    client: Result<MessagesClient, RequestError>,
    revision: u64,
    started: bool,
    options: Load<Vec<MessagePreference>>,
    words: Load<MessageKeywords>,
    input: Entity<InputState>,
    _input_events: Subscription,

    request: Option<Task<()>>,
    work: Option<Task<()>>,
    pub(super) panel: Option<Panel>,
    save_error: Option<(Panel, String)>,
    pending_toggle: Option<(MessageToggle, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Inbox,
    Keywords,
}

impl gpui_kit::EventEmitter<crate::SettingsEvent> for MessageSettings {}
impl Panel {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Inbox => ACCOUNT_SETTINGS,
            Self::Keywords => KEYWORDS,
        }
    }
}
fn nested_toggle(items: &[MessagePreference], key: MessageToggle) -> Option<bool> {
    let parent = match key {
        MessageToggle::FoldGroup => MessageToggle::ReceiveGroup,
        MessageToggle::FoldUnfollowed => MessageToggle::ReceiveUnfollowed,
        _ => return Some(false),
    };
    items.contains(&MessagePreference::Toggle(parent, true)).then_some(true)
}

fn keyword_summary(count: usize) -> String {
    match count {
        0 => "未设置".into(),
        count => format!("{count} 个词"),
    }
}

fn inbox_summary(items: &[MessagePreference]) -> String {
    let mut parts = Vec::new();
    for (key, on, off) in [
        (MessageToggle::InterceptSuspicious, "不良拦截", "未开启拦截"),
        (MessageToggle::ReceiveUnfollowed, "允许私信", "拒收未关注人私信"),
    ] {
        if items.contains(&MessagePreference::Toggle(key, true)) {
            parts.push(on);
        } else if items.contains(&MessagePreference::Toggle(key, false)) {
            parts.push(off);
        }
    }
    if parts.is_empty() {
        "查看设置".into()
    } else {
        parts.join(" · ")
    }
}

impl MessageSettings {
    pub(super) fn matches(query: &str) -> bool {
        let labels = [ACCOUNT_SETTINGS, INTERACTION_REMINDERS, DIRECT_MESSAGES, KEYWORDS];
        labels
            .into_iter()
            .chain(
                [PRIVATE_ALERTS, LIKE_ALERTS]
                    .into_iter()
                    .chain(INBOX_TOGGLES)
                    .flat_map(|(_, title, description)| [title, description]),
            )
            .chain(AUDIENCE_REMINDERS.map(|(_, _, description)| description))
            .any(|label| label.contains(query))
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入消息屏蔽词，回车添加"));
        let events = cx.subscribe_in(&input, window, |view, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => view.add_keyword(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        Self {
            client: crate::application(cx).messages_client(),
            revision: AccountChanges::revision(cx, Purpose::Main),
            started: false,
            options: Load::Loading,
            words: Load::Loading,
            input,
            _input_events: events,

            request: None,
            work: None,
            panel: None,
            save_error: None,
            pending_toggle: None,
        }
    }

    pub(crate) fn refresh_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let revision = AccountChanges::revision(cx, Purpose::Main);
        if self.revision == revision {
            return;
        }
        self.revision = revision;
        self.client = crate::application(cx).messages_client();
        self.started = false;
        self.options = Load::Loading;
        self.words = Load::Loading;
        self.request = None;
        self.work = None;
        self.pending_toggle = None;
        self.save_error = None;
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn load_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.started = true;
        let Ok(client) = self.client.as_ref().cloned() else {
            return;
        };
        if !matches!(self.options, Load::Ready(_)) {
            self.options = Load::Loading;
        }
        if !matches!(self.words, Load::Ready(_)) {
            self.words = Load::Loading;
        }
        self.request = Some(cx.spawn_in(window, async move |view, cx| {
            let (options, words) = cx
                .background_executor()
                .spawn(async move { (client.settings(), client.keywords()) })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.request = None;
                view.pending_toggle = None;
                view.options = options.into();
                view.words = words.into();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn needs_login(&self) -> bool {
        matches!(&self.options, Load::Failed(error) if error.needs_sign_in())
            || matches!(&self.words, Load::Failed(error) if error.needs_sign_in())
    }

    fn reload_after_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_account(window, cx);
        if !self.started {
            self.load_settings(window, cx);
        }
    }

    fn run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        panel: Panel,
        request: impl FnOnce(&MessagesClient) -> Result<(), RequestError> + Clone + Send + 'static,
        finish: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.refresh_account(window, cx);
        if self.busy() {
            return;
        }
        let Ok(client) = self.client.as_ref().cloned() else {
            return;
        };
        let target = LoginTarget::for_account(Purpose::Main, Some(client.owner()));
        let retry = request.clone();
        self.save_error = None;
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx.background_executor().spawn(async move { request(&client) }).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.work = None;
                if view.revision != AccountChanges::revision(cx, Purpose::Main) {
                    view.refresh_account(window, cx);
                    view.load_settings(window, cx);
                    cx.notify();
                    return;
                }
                if result.is_err() {
                    view.pending_toggle = None;
                }
                match result {
                    Ok(()) => finish(view, window, cx),
                    Err(RequestError::SignIn(_)) => {
                        offer_login(target, window, cx, move |view, window, cx| {
                            view.run(window, cx, panel, retry, finish);
                        });
                    }
                    Err(error) => view.save_error = Some((panel, format!("保存失败。{error}"))),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn edit_setting(
        &mut self,
        preference: MessagePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
            return;
        }
        if let MessagePreference::Toggle(key, enabled) = preference {
            self.pending_toggle = Some((key, enabled));
        }
        self.run(
            window,
            cx,
            Panel::Inbox,
            move |client| client.set_setting(preference),
            Self::load_settings,
        );
    }

    fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Load::Ready(keywords) = &self.words else {
            return;
        };
        let value = self.input.read(cx).value();
        let Ok(keyword) = keywords.candidate(&value).map(str::to_owned) else {
            return;
        };
        let request = keyword.clone();
        self.run(
            window,
            cx,
            Panel::Keywords,
            move |client| client.add_keyword(&request),
            move |view, window, cx| {
                if view.input.read(cx).value().trim() == keyword {
                    view.input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                view.load_settings(window, cx);
            },
        );
    }

    fn remove_keyword(&mut self, keyword: String, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            window,
            cx,
            Panel::Keywords,
            move |client: &MessagesClient| client.delete_keyword(&keyword),
            Self::load_settings,
        );
    }

    fn busy(&self) -> bool {
        self.work.is_some() || self.request.is_some()
    }

    fn controls(&self, cx: &Context<Self>) -> Div {
        if let Err(error) = &self.client {
            return row_inset().child(hint(error.to_string(), cx));
        }
        if self.needs_login() {
            return row_inset()
                .flex()
                .items_center()
                .justify_between()
                .child(hint("主账号登录已过期", cx))
                .child(login_button(
                    "renew-message-account",
                    Purpose::Main,
                    cx,
                    Self::reload_after_login,
                ));
        }
        if let Some(panel) = self.panel {
            return div()
                .flex()
                .flex_col()
                .gap(SECTION_GAP)
                .children(self.sync_status(panel, cx))
                .child(match panel {
                    Panel::Inbox => self.server_settings(cx),
                    Panel::Keywords => self.keyword_settings(cx),
                });
        }
        let inbox = match &self.options {
            Load::Loading => "加载中…".into(),
            Load::Failed(_) => "加载失败，点击查看".into(),
            Load::Ready(items) => inbox_summary(items),
        };
        let words = match &self.words {
            Load::Loading => "加载中…".into(),
            Load::Failed(_) => "加载失败，点击查看".into(),
            Load::Ready(keywords) => keyword_summary(keywords.words.len()),
        };
        divided_rows(
            [(Panel::Inbox, inbox), (Panel::Keywords, words)].map(|(panel, summary)| {
                crate::SettingsDetail::Messages(panel).entry(hint(summary, cx).truncate(), cx)
            }),
            cx,
        )
    }

    fn sync_status(&self, panel: Panel, cx: &Context<Self>) -> Option<Div> {
        if self.work.is_some() {
            Some(hint("正在保存…", cx))
        } else if self.request.is_some() && matches!(self.options, Load::Ready(_)) {
            Some(hint("正在同步…", cx))
        } else {
            self.save_error
                .as_ref()
                .filter(|(target, _)| *target == panel)
                .map(|(_, error)| hint(error.clone(), cx))
        }
    }

    fn server_settings(&self, cx: &Context<Self>) -> Div {
        let status = match &self.options {
            Load::Loading => hint("正在加载消息设置…", cx),
            Load::Failed(error) => self.settings_retry(error, "retry-message-options", cx),
            Load::Ready(items) if items.is_empty() => hint("当前账号没有可修改的消息设置", cx),
            Load::Ready(items) => {
                let mut displayed;
                let items = if let Some((key, enabled)) = self.pending_toggle {
                    displayed = items.clone();
                    for item in &mut displayed {
                        if matches!(*item, MessagePreference::Toggle(current, _) if current == key) {
                            *item = MessagePreference::Toggle(key, enabled);
                        }
                    }
                    &displayed
                } else {
                    items
                };
                let reminders =
                    self.toggle_row(items, PRIVATE_ALERTS, cx)
                        .into_iter()
                        .chain(AUDIENCE_REMINDERS.into_iter().filter_map(|(key, kind, _)| {
                            self.audience_row(items, key, kind.label(), cx)
                        }))
                        .chain(self.toggle_row(items, LIKE_ALERTS, cx))
                        .collect::<Vec<_>>();
                let inbox = INBOX_TOGGLES
                    .into_iter()
                    .filter_map(|option| self.toggle_row(items, option, cx))
                    .collect::<Vec<_>>();
                return div().flex().flex_col().gap(SECTION_GAP).children(
                    [(INTERACTION_REMINDERS, reminders), (DIRECT_MESSAGES, inbox)]
                        .into_iter()
                        .filter(|(_, rows)| !rows.is_empty())
                        .map(|(title, rows)| section(title, None, rows, cx)),
                );
            }
        };
        section(ACCOUNT_SETTINGS, None, [row_inset().child(status)], cx)
    }

    fn toggle_row(
        &self,
        items: &[MessagePreference],
        (key, title, description): (MessageToggle, &'static str, &'static str),
        cx: &Context<Self>,
    ) -> Option<Div> {
        let enabled = items.iter().find_map(|item| match item {
            MessagePreference::Toggle(setting, enabled) if *setting == key => Some(*enabled),
            _ => None,
        })?;
        let nested = nested_toggle(items, key)?;
        let control = settings_switch(("message-switch", key as usize), title, enabled, cx)
            .disabled(self.busy())
            .on_change(cx.listener(move |view, &checked, window, cx| {
                view.edit_setting(MessagePreference::Toggle(key, checked), window, cx);
            }));
        let row = SettingRow::new(title, control).help(description).render(cx);
        Some(row.when(nested, |row| row.ml_5()))
    }

    fn audience_row(
        &self,
        items: &[MessagePreference],
        key: MessageAudienceSetting,
        title: &'static str,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let selected = items.iter().find_map(|item| match item {
            MessagePreference::Audience(setting, audience) if *setting == key => Some(*audience),
            _ => None,
        })?;
        let control = segmented_control(
            ("message-audience", key as usize),
            AUDIENCES.map(|(_, label)| label),
            AUDIENCES.iter().position(|(option, _)| *option == selected),
            self.busy(),
            cx.listener(move |view, &index: &usize, window, cx| {
                let next = AUDIENCES[index].0;
                if next != selected {
                    view.edit_setting(MessagePreference::Audience(key, next), window, cx);
                }
            }),
            cx,
        );
        Some(SettingRow::new(title, control).render(cx))
    }

    fn keyword_settings(&self, cx: &Context<Self>) -> Div {
        let words = match &self.words {
            Load::Loading => hint("正在加载消息屏蔽词…", cx),
            Load::Failed(error) => self.settings_retry(error, "retry-message-words", cx),
            Load::Ready(keywords) if keywords.words.is_empty() => hint("暂无消息屏蔽词", cx),
            Load::Ready(keywords) => {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(keywords.words.iter().map(|word| {
                        let word = word.clone();
                        keyword_chip(format!("remove-keyword-{word}"), &word, self.busy()).on_click(
                            cx.listener(move |view, _, window, cx| {
                                view.remove_keyword(word.clone(), window, cx)
                            }),
                        )
                    }))
            }
        };
        let value = self.input.read(cx).value();
        let candidate = match &self.words {
            Load::Ready(keywords) => Some(keywords.candidate(&value)),
            _ => None,
        };
        let add_disabled = !matches!(candidate, Some(Ok(_))) || self.busy();
        let validation_message = match candidate {
            Some(Err(KeywordInputError::TooLong { max })) => {
                Some(format!("每条屏蔽词最多 {max} 个字符。"))
            }
            Some(Err(KeywordInputError::TooMany { max })) => {
                Some(format!("已达到 {max} 条屏蔽词上限。"))
            }
            _ => None,
        };
        let add_button = InputGroupButton::new("add-keyword")
            .label("添加")
            .secondary()
            .outline()
            .xsmall()
            .disabled(add_disabled)
            .on_click(cx.listener(|view, _, window, cx| view.add_keyword(window, cx)));
        let entry = SettingRow::new(
            "新增屏蔽词",
            InputGroup::new("message-keyword-group")
                .small()
                .h(CONTROL_HEIGHT)
                .rounded(CONTROL_RADIUS)
                .border_color(control_border(cx))
                .bg(input_surface(cx))
                .input(Input::new(&self.input).accessibility_id("message-keyword"))
                .addon(
                    InputGroupAddon::new("message-keyword-actions")
                        .align(InputGroupAddonAlignment::InlineEnd)
                        .child(add_button),
                ),
        )
        .layout(RowLayout::Editor)
        .status(
            validation_message
                .map(|message| hint(message, cx).text_color(cx.theme().danger).into_any_element()),
        )
        .render(cx);
        let saved = SettingRow::new("已添加", words).layout(RowLayout::Editor).render(cx);
        section(KEYWORDS, None, [entry, saved], cx)
    }

    fn settings_retry(&self, error: &RequestError, id: &'static str, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(hint(error.to_string(), cx))
            .child(
                Button::new(id)
                    .label("重试加载")
                    .secondary()
                    .outline()
                    .small()
                    .disabled(self.busy())
                    .on_click(cx.listener(|view, _, window, cx| view.load_settings(window, cx))),
            )
    }
}

impl gpui_kit::Render for MessageSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_account(window, cx);
        if !self.started {
            self.load_settings(window, cx);
        }
        self.controls(cx)
    }
}

impl SettingsView {
    pub(super) fn badge_choices(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let mut prefs = self.settings.messages;
        toggle_group().children(BadgeSource::ALL.map(|source| {
            let visible = source.visible(&prefs);
            let checked = visible && *source.flag(&mut prefs);
            let label = source.label();
            let chip = toggle_chip(label, source.short_label(), label, checked, palette);
            if !visible {
                return chip.disabled(true).tooltip("已隐藏「收到的赞」入口");
            }
            chip.on_click(cx.listener(move |view, _, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    let flag = source.flag(&mut settings.messages);
                    *flag = !*flag;
                });
            }))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_controls_require_their_own_enabled_parent() {
        use MessageToggle::*;
        for (parent, child) in [(ReceiveGroup, FoldGroup), (ReceiveUnfollowed, FoldUnfollowed)] {
            assert_eq!(nested_toggle(&[], child), None);
            assert_eq!(nested_toggle(&[MessagePreference::Toggle(parent, false)], child), None);
            assert_eq!(nested_toggle(&[MessagePreference::Toggle(parent, true)], child), Some(true));
            assert_eq!(nested_toggle(&[], parent), Some(false));
        }
    }

    #[test]
    fn cloud_entries_describe_saved_options_and_empty_keywords() {
        assert_eq!(keyword_summary(0), "未设置");
        assert_eq!(keyword_summary(3), "3 个词");
        assert_eq!(inbox_summary(&[]), "查看设置");
        assert_eq!(
            inbox_summary(&[
                MessagePreference::Toggle(MessageToggle::ReceiveUnfollowed, true),
                MessagePreference::Toggle(MessageToggle::InterceptSuspicious, true),
            ]),
            "不良拦截 · 允许私信"
        );
    }

    #[test]
    fn inbox_summary_does_not_infer_missing_settings() {
        assert_eq!(
            inbox_summary(&[MessagePreference::Toggle(MessageToggle::ReceiveUnfollowed, true)]),
            "允许私信"
        );
        assert_eq!(
            inbox_summary(&[MessagePreference::Toggle(MessageToggle::InterceptSuspicious, false)]),
            "未开启拦截"
        );
    }
}
