use app_core::accounts::LoginTarget;
pub use ui_core::preferences::message_badge as badge;
mod contacts;
mod inbox;
mod notices;
#[cfg(target_os = "linux")]
mod notification;

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use app_core::{
    RequestError,
    accounts::Purpose,
    comments::Emote,
    messages::{AssistantCursor, AssistantMessage, MessagesClient, NoticeKind, UnreadCounts},
};
use gpui_kit::{
    Context, Div, ElementId, Entity, EventEmitter, FontWeight, Pixels, ListState, ListAlignment,
    ScrollHandle, Subscription, Task, Window,
    assets::IconName,
    base::input::InputState,
    component::{
        Disableable, Selectable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_core::snapshot::{Load, Read};
use ui_core::accounts::AccountChanges;
use ui_account::{AccountView, offer_login};
use ui_core::{navigation::MessageTab, preferences::MessagePrefs};
use ui_kit::ui::{self, ConfirmAction, Palette};

use self::{badge::shown_count, contacts::Contacts, inbox::InboxState, notices::Notices};

const NOTICE_TABS: [(NoticeKind, &str, IconName); 4] = [
    (NoticeKind::Reply, "回复我的", IconName::MessageSquare),
    (NoticeKind::Mention, "我的", IconName::AtSign),
    (NoticeKind::Like, "收到的赞", IconName::Heart),
    (NoticeKind::System, "系统通知", IconName::Bell),
];

const UNREAD_FRESHNESS: Duration = Duration::from_secs(30);

pub enum MessageEvent {
    Open(String),
    OpenContent(app_core::links::LinkTarget),
    SelectTab(MessageTab),
    UnreadChanged,
}

enum Screen {
    Inbox,
    Assistant(Paged<AssistantMessage, AssistantCursor>),
    Notices(Notices),
    Contacts(Contacts),
}

impl Screen {
    fn tab(&self) -> MessageTab {
        match self {
            Self::Inbox | Self::Assistant(_) => MessageTab::Inbox,
            Self::Notices(page) => MessageTab::Notices(page.kind),
            Self::Contacts(page) => page.from_tab,
        }
    }
}

struct Paged<T, C> {
    rows: ListState,
    items: Vec<T>,
    next: Option<C>,
    status: Read<()>,
}

impl<T, C: Clone> Paged<T, C> {
    fn loading(&self) -> bool {
        matches!(self.status, Read::Loading { .. })
    }

    fn load(&mut self, reset: bool, fetch: impl FnOnce(Option<C>) -> Task<()>) {
        if !reset && self.loading() {
            return;
        }
        if reset {
            self.items.clear();
            self.rows.reset(1);
            self.next = None;
        }
        self.status = Read::Loading { _task: fetch(self.next.clone()) };
    }

    fn complete(&mut self, result: Result<(Vec<T>, Option<C>), RequestError>, prepend: bool) -> bool {
        match result {
            Ok((mut items, next)) => {
                if prepend {
                    self.rows.splice(1..1, items.len());
                    items.append(&mut self.items);
                    self.items = items;
                } else {
                    let end = self.rows.item_count();
                    self.rows.splice(end - 1..end, items.len() + 1);
                    self.items.extend(items);
                }
                self.next = next;
                self.status = Read::Ready(());
                true
            }
            Err(error) => {
                self.status = Read::Failed(error);
                false
            }
        }
    }
}

impl<T, C> Default for Paged<T, C> {
    fn default() -> Self {
        Self {
            rows: ListState::new(1, ListAlignment::Top, px(240.)),
            items: Vec::new(),
            next: None,
            status: Read::Idle,
        }
    }
}

const DEFAULT_INBOX_WIDTH: f32 = 326.;
const MIN_INBOX_WIDTH: f32 = 216.;
const MAX_INBOX_WIDTH: f32 = 440.;
const MIN_CHAT_WIDTH: f32 = 360.;
const MIN_SPLIT_WIDTH: f32 = 700.;

#[derive(Clone, Copy, PartialEq)]
struct MessageLayout {
    width: f32,
    scale: f32,
    inbox_width: f32,
}

impl Default for MessageLayout {
    fn default() -> Self {
        Self {
            width: 0.,
            scale: 1.,
            inbox_width: DEFAULT_INBOX_WIDTH,
        }
    }
}

impl MessageLayout {
    fn narrow(self) -> bool {
        self.width < MIN_SPLIT_WIDTH
    }

    fn inbox_width(self) -> f32 {
        if self.narrow() {
            self.width
        } else {
            self.inbox_width.min(self.inbox_width_limit())
        }
    }

    fn chat_width(self) -> f32 {
        if self.narrow() {
            self.width
        } else {
            self.width - self.inbox_width()
        }
    }

    fn inbox_width_limit(self) -> f32 {
        (self.width - MIN_CHAT_WIDTH).clamp(MIN_INBOX_WIDTH, MAX_INBOX_WIDTH)
    }

    fn resize_inbox(&mut self, width: Option<Pixels>) -> bool {
        let requested = width.map_or(DEFAULT_INBOX_WIDTH, |width| {
            (f32::from(width) / self.scale).clamp(MIN_INBOX_WIDTH, self.inbox_width_limit())
        });
        let changed = self.inbox_width != requested;
        self.inbox_width = requested;
        changed
    }
}

pub struct MessagesView {
    client: Result<Option<MessagesClient>, RequestError>,
    accounts: Entity<AccountView>,
    _account_profiles: Subscription,
    revision: u64,
    unread: Option<(UnreadCounts, Instant)>,
    unread_request: Option<Task<()>>,
    notifications_enabled: bool,
    #[cfg(target_os = "linux")]
    notification_poll: Option<Task<()>>,
    inbox: InboxState,
    assistant_trigger: gpui_kit::FocusHandle,
    screen: Screen,
    notice_emotes: Option<BTreeMap<String, Emote>>,
    notice_emote_request: Option<Task<()>>,
    work: Option<Task<()>>,
    feedback: Option<String>,
    palette: Palette,
    prefs: MessagePrefs,
    layout: MessageLayout,
    scrolls: RefCell<HashMap<&'static str, ScrollHandle>>,
}

impl EventEmitter<MessageEvent> for MessagesView {}

impl MessagesView {
    pub fn monitor(
        prefs: MessagePrefs,
        notifications_enabled: bool,
        accounts: Entity<AccountView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::with_client(Ok(None), prefs, notifications_enabled, accounts, cx);
        let api = ui_core::services::application(cx);
        view.unread_request = Some(cx.spawn(async move |view, cx| {
            let client = cx
                .background_executor()
                .spawn(async move { api.selected_messages_client() })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.client = client;
                view.start_unread(cx);
            });
        }));
        view
    }

    pub fn new(
        prefs: MessagePrefs,
        notifications_enabled: bool,
        accounts: Entity<AccountView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_client(Self::read_client(cx), prefs, notifications_enabled, accounts, cx)
    }

    fn with_client(
        client: Result<Option<MessagesClient>, RequestError>,
        prefs: MessagePrefs,
        notifications_enabled: bool,
        accounts: Entity<AccountView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            client,
            _account_profiles: cx.observe(&accounts, |_, _, cx| cx.notify()),
            accounts,
            revision: AccountChanges::revision(cx, Purpose::Main),
            unread: None,
            unread_request: None,
            notifications_enabled,
            #[cfg(target_os = "linux")]
            notification_poll: None,
            inbox: InboxState::default(),
            assistant_trigger: cx.focus_handle().tab_stop(true),
            screen: Screen::Inbox,
            notice_emotes: None,
            notice_emote_request: None,
            work: None,
            feedback: None,
            palette: Palette::LIGHT,
            prefs,
            layout: MessageLayout::default(),
            scrolls: RefCell::default(),
        };
        view.start_unread(cx);
        view
    }

    fn start_unread(&mut self, cx: &mut Context<Self>) {
        self.unread = None;
        self.unread_request.take();
        #[cfg(target_os = "linux")]
        {
            self.notification_poll.take();
            if self.notifications_enabled
                && let Ok(Some(client)) = &self.client
            {
                self.notification_poll = Some(notification::poll(client.clone(), cx));
                return;
            }
        }
        self.refresh_unread(cx);
    }

    fn read_client(cx: &Context<Self>) -> Result<Option<MessagesClient>, RequestError> {
        ui_core::services::application(cx).selected_messages_client()
    }

    fn retry_client(&mut self, cx: &mut Context<Self>) {
        if self.client.is_ok() {
            return;
        }
        self.client = Self::read_client(cx);
        self.start_unread(cx);
        match self.screen {
            Screen::Inbox => {
                self.load_inbox(true, cx);
                self.load_history(true, cx);
            }
            Screen::Assistant(_) => self.load_assistant(true, cx),
            Screen::Notices(_) => self.refresh_notices(cx),
            Screen::Contacts(_) => self.load_contacts(true, cx),
        }
        cx.notify();
    }

    pub fn account_changed(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        let revision = AccountChanges::revision(cx, Purpose::Main);
        if revision == self.revision {
            return;
        }
        let client = Self::read_client(cx);
        if let (Ok(Some(previous)), Ok(Some(current))) = (&self.client, &client)
            && previous.owner() == current.owner()
        {
            self.client = client;
            self.revision = revision;
            self.start_unread(cx);
            cx.emit(MessageEvent::UnreadChanged);
            cx.notify();
            return;
        }
        let tab = self.screen.tab();
        let share = match &self.screen {
            Screen::Contacts(contacts) => contacts.share_card().cloned(),
            _ => None,
        };
        *self = Self {
            layout: self.layout,
            palette: self.palette,
            ..Self::with_client(
                client,
                self.prefs,
                self.notifications_enabled,
                self.accounts.clone(),
                cx,
            )
        };
        cx.emit(MessageEvent::UnreadChanged);
        if active {
            if let Some(card) = share {
                self.open_contacts(Some(card), tab, window, cx);
            } else {
                self.activate_tab(tab, self.prefs, cx);
            }
        }
        cx.notify();
    }

    pub fn activate_tab(&mut self, tab: MessageTab, prefs: MessagePrefs, cx: &mut Context<Self>) {
        self.set_preferences(prefs, cx);
        if self.screen.tab() != tab {
            self.select_tab(tab, cx);
        }
        if !matches!(self.client, Ok(Some(_))) {
            return;
        }
        if self.inbox.needs_load() && matches!(self.screen, Screen::Inbox | Screen::Assistant(_)) {
            self.load_inbox(true, cx);
        }
        if self.unread_request.is_none()
            && self
                .unread
                .is_none_or(|(_, updated)| updated.elapsed() >= UNREAD_FRESHNESS)
        {
            self.refresh_unread(cx);
        }
    }

    pub fn set_layout(
        &mut self,
        width: f32,
        scale: f32,
        palette: Palette,
        prefs: MessagePrefs,
        cx: &mut Context<Self>,
    ) {
        let layout = MessageLayout { width: width / scale, scale, ..self.layout };
        if (self.layout, self.palette) != (layout, palette) {
            (self.layout, self.palette) = (layout, palette);
            cx.notify();
        }
        self.set_preferences(prefs, cx);
    }

    pub fn set_preferences(&mut self, prefs: MessagePrefs, cx: &mut Context<Self>) {
        if self.prefs == prefs {
            return;
        }
        self.prefs = prefs;
        if prefs.hide_likes
            && matches!(&self.screen, Screen::Notices(page) if page.kind == NoticeKind::Like)
        {
            self.open_inbox(cx);
        }
        cx.notify();
    }

    pub fn badge(&self, prefs: MessagePrefs) -> u64 {
        self.unread_counts()
            .as_ref()
            .map_or(0, |unread| shown_count(unread, prefs))
    }

    pub fn set_feedback(&mut self, feedback: Option<String>, cx: &mut Context<Self>) {
        self.feedback = feedback;
        cx.notify();
    }

    fn refresh_unread(&mut self, cx: &mut Context<Self>) {
        if let Ok(Some(client)) = self.client.as_ref() {
            self.unread_request = Some(Self::fetch(
                cx,
                client.clone(),
                |client| client.unread(),
                |view, result, cx| {
                    view.unread_request = None;
                    if let Ok(unread) = result {
                        view.set_unread(unread, cx);
                    }
                },
            ));
        }
    }

    pub fn unread_counts(&self) -> Option<UnreadCounts> {
        self.unread.map(|(counts, _)| counts)
    }

    pub fn set_unread(&mut self, unread: UnreadCounts, cx: &mut Context<Self>) {
        self.unread = Some((unread, Instant::now()));
        cx.emit(MessageEvent::UnreadChanged);
        cx.notify();
    }

    fn fetch<T: Send + 'static>(
        cx: &mut Context<Self>,
        client: MessagesClient,
        request: impl FnOnce(&MessagesClient) -> Result<T, RequestError> + Send + 'static,
        finish: impl FnOnce(&mut Self, Result<T, RequestError>, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move { request(&client) }).await;
            let _ = view.update(cx, |view, cx| finish(view, result, cx));
        })
    }

    fn run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        request: impl FnOnce(&MessagesClient) -> Result<(), RequestError> + Clone + Send + 'static,
        finish: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.work.is_some() {
            return;
        }
        let Ok(Some(client)) = self.client.as_ref().cloned() else {
            return;
        };
        let target = LoginTarget::for_account(Purpose::Main, Some(client.owner()));
        let retry = request.clone();
        self.feedback = None;
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx.background_executor().spawn(async move { request(&client) }).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.work = None;
                match result {
                    Ok(()) => finish(view, window, cx),
                    Err(RequestError::SignIn(message)) => {
                        view.feedback = Some(message);
                        offer_login(target, window, cx, move |view, window, cx| {
                            view.run(window, cx, retry, finish);
                        });
                    }
                    Err(error) => view.feedback = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn confirm(
        &mut self,
        (title, detail): (&'static str, Option<&'static str>),
        action: ConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
        request: impl FnOnce(&MessagesClient) -> Result<(), RequestError> + Clone + Send + 'static,
        finish: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.work.is_some() {
            return;
        }
        let response = ui::confirm(window, cx, title, detail.map(Into::into), action);
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let accepted = response.recv().await == Ok(true);
            let _ = view.update_in(cx, |view, window, cx| {
                view.work = None;
                if accepted {
                    view.run(window, cx, request, finish);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn change_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.feedback = None;
        self.screen = screen;
        cx.notify();
    }

    fn open_inbox(&mut self, cx: &mut Context<Self>) {
        self.change_screen(Screen::Inbox, cx);
        if self.inbox.needs_load() {
            self.load_inbox(true, cx);
        }
    }

    pub fn select_tab(&mut self, tab: MessageTab, cx: &mut Context<Self>) {
        let tab = if self.prefs.hide_likes && tab == MessageTab::Notices(NoticeKind::Like) {
            MessageTab::Inbox
        } else {
            tab
        };
        if !matches!(self.screen, Screen::Contacts(_) | Screen::Assistant(_)) && self.screen.tab() == tab
        {
            return;
        }
        match tab {
            MessageTab::Inbox => self.open_inbox(cx),
            MessageTab::Notices(kind) => self.open_notices(kind, cx),
        }
    }

    fn header_button(&self, id: &'static str, label: &str, icon: IconName) -> Button {
        Button::new(id).label(label.to_string()).icon(icon).ghost()
    }

    fn refresh_button(&self, id: &'static str, label: &str) -> Button {
        self.header_button(id, label, IconName::RefreshCw)
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.screen {
            Screen::Inbox => {
                self.load_inbox(true, cx);
                self.refresh_unread(cx);
            }
            Screen::Assistant(_) => self.load_assistant(true, cx),
            Screen::Notices(_) => self.refresh_notices(cx),
            Screen::Contacts(_) => self.load_contacts(true, cx),
        }
    }

    fn write_button(&self, id: impl Into<ElementId>, label: &str) -> Button {
        Button::new(id).label(label.to_string()).disabled(self.work.is_some())
    }

    fn list_status<T, C>(
        &self,
        list: &Paged<T, C>,
        empty: &str,
        more: &str,
        id: &'static str,
        load: impl Fn(&mut Self, bool, &mut Context<Self>) + Clone + 'static,
        cx: &Context<Self>,
    ) -> Div {
        match &list.status {
            Read::Idle | Read::Loading { .. } => self.caption("加载中…"),
            Read::Failed(error) if error.needs_sign_in() => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.caption(error.to_string()))
                .child(ui_account::login_button(id, Purpose::Main, cx, move |view, _, cx| {
                    load(view, false, cx);
                })),
            Read::Failed(error) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.caption(error.to_string()))
                .child(
                    self.refresh_button(id, "重试")
                        .on_click(cx.listener(move |view, _, _, cx| load(view, false, cx))),
                ),
            Read::Ready(()) if list.next.is_some() => div().child(
                self.header_button(id, more, IconName::ChevronDown)
                    .on_click(cx.listener(move |view, _, _, cx| load(view, false, cx))),
            ),
            Read::Ready(()) if list.items.is_empty() => self.caption(empty.to_owned()),
            Read::Ready(()) => div(),
        }
    }

    fn caption(&self, text: impl Into<gpui_kit::SharedString>) -> Div {
        ui::caption(self.palette).text_sm().child(text.into())
    }

    fn divider(&self) -> Div {
        div().border_b_1().border_color(self.palette.panel_border()).flex_none()
    }

    fn scroll_panel(&self, id: &'static str, content: Div) -> Div {
        let mut scrolls = self.scrolls.borrow_mut();
        let scroll = scrolls.entry(id).or_default();
        ui::scroll_area(scroll, content.id(id).p_3())
    }

    fn avatar(&self, image: Option<&String>, name: &str) -> Div {
        div()
            .size(px(36.))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .bg(self.palette.subtle_fill())
            .flex()
            .items_center()
            .justify_center()
            .child(if image.is_some() {
                ui::avatar(image)
            } else {
                self.caption(name.chars().next().unwrap_or('·').to_string())
            })
    }

    fn title(&self, text: impl Into<gpui_kit::SharedString>) -> Div {
        div().font_weight(FontWeight::SEMIBOLD).child(text.into())
    }
}

impl Render for MessagesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.client {
            Ok(None) => {
                return ui::AuthGateEmptyState::Messages.render(
                    self.palette,
                    cx,
                    ui_account::open_guest_login,
                );
            }
            Err(error) => {
                let action = if error.needs_sign_in() {
                    ui_account::login_button("messages-sign-in", Purpose::Main, cx, |view, _, cx| {
                        view.retry_client(cx)
                    })
                    .into_any_element()
                } else {
                    self.refresh_button("retry-messages-client", "重试")
                        .on_click(cx.listener(|view, _, _, cx| view.retry_client(cx)))
                        .into_any_element()
                };
                return div().flex_1().p_4().child(
                    ui::status(
                        self.palette,
                        ui::Notice::Error,
                        "暂时无法查看消息",
                        Some(&error.to_string()),
                    )
                    .child(action),
                );
            }
            Ok(Some(_)) => {}
        }
        if matches!(self.screen, Screen::Inbox) {
            self.acknowledge_displayed_chat(cx);
        }
        let tab_style = |button: Button, selected: bool| {
            button
                .selected(selected)
                .when(selected && self.palette.has_wallpaper(), |tab| {
                    tab.bg(self.palette.selection_fill())
                        .text_color(rgb(self.palette.selection_ink()))
                        .font_weight(FontWeight::SEMIBOLD)
                })
        };
        let private_count = self.unread_counts().map_or(0, |counts| counts.conversations);
        let tabs = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div().child(
                    Button::new("private-messages")
                        .label(count_label("私信", private_count))
                        .icon(IconName::MessagesSquare)
                        .ghost()
                        .map(|tab| {
                            tab_style(tab, matches!(self.screen, Screen::Inbox | Screen::Assistant(_)))
                        })
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(MessageEvent::SelectTab(MessageTab::Inbox));
                        })),
                ),
            )
            .children(
                NOTICE_TABS
                    .iter()
                    .filter(|(kind, _, _)| *kind != NoticeKind::Like || !self.prefs.hide_likes)
                    .map(|&(kind, name, icon)| {
                        let count = self.unread_counts().map_or(0, |counts| counts.for_notice(kind));
                        Button::new(("notice-tab", kind as usize))
                            .label(count_label(name, count))
                            .accessibility_label(count_label(kind.label(), count))
                            .icon(icon)
                            .ghost()
                            .map(|tab| {
                                tab_style(
                                    tab,
                                    matches!(&self.screen, Screen::Notices(page) if page.kind == kind),
                                )
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(MessageEvent::SelectTab(MessageTab::Notices(kind)));
                            }))
                    }),
            );
        let tools = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        matches!(self.screen, Screen::Inbox)
                            .then(|| self.mark_group_read_button(cx))
                            .flatten(),
                    )
                    .children(
                        matches!(self.screen, Screen::Inbox | Screen::Assistant(_))
                            .then(|| self.inbox_shortcuts(cx)),
                    )
                    .child(
                        self.header_button("messages-contacts", "通讯录", IconName::Users)
                            .map(|tab| tab_style(tab, matches!(self.screen, Screen::Contacts(_))))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_contacts(None, view.screen.tab(), window, cx)
                            })),
                    ),
            )
            .child(
                self.refresh_button("refresh-messages", "刷新")
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
            )
            .child(
                self.header_button("messages-settings", "消息设置", IconName::Settings)
                    .on_click(|_, window, cx| {
                        use ui_core::{actions::OpenSettings, navigation::SettingsSection as Section};
                        window.dispatch_action(Box::new(OpenSettings::Section(Section::Accounts)), cx)
                    }),
            );
        let body = match &self.screen {
            Screen::Inbox | Screen::Assistant(_) => self.inbox_view(window, cx),
            Screen::Notices(page) => self.notices_view(page, cx),
            Screen::Contacts(page) => self.contacts_view(page, cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(self.palette.control_fill())
                    .child(tabs)
                    .children(
                        matches!(self.screen, Screen::Inbox)
                            .then(|| self.inbox_group_controls(cx))
                            .flatten(),
                    )
                    .child(tools),
            )
            .child(self.divider())
            .children(
                self.feedback
                    .as_ref()
                    .map(|notice| self.caption(notice.clone()).flex_none().px_4().py_2()),
            )
            .child(body)
    }
}

fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<MessagesView>,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

pub fn count_label(label: &str, count: u64) -> String {
    match count {
        0 => label.to_owned(),
        1..=99 => format!("{label}  {count}"),
        _ => format!("{label}  99+"),
    }
}
