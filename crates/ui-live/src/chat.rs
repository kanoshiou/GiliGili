mod panels;
mod render;
mod super_chat;

use std::{num::NonZeroU64, time::Duration};

use app_core::{
    RequestError,
    accounts::Purpose,
    live_events::{DanmakuSender, LiveDanmaku},
    live_interaction::{
        FanMedal, LiveClient, LiveEmote, MedalDisplay, OutgoingDanmaku, RankEntry, RankPeriod, ReplyTo,
        ReportReason, Shields,
    },
};
use gpui_kit::{
    AppContext, Context, Entity, Focusable, FollowMode, ListAlignment, ListState, Subscription, Task,
    Window,
    base::input::{InputEvent, InputState},
    component::WindowExt,
    px,
};

use media_core::playback::Phase;
use ui_kit::ui::player::compose::EditorFocus;

use super::{LiveView, State};

type Response<T> = Result<T, RequestError>;
const LIKE_CONFIRMATION_DURATION: Duration = Duration::from_secs(1);
const SEND_CONFIRMATION_DURATION: Duration = Duration::from_millis(1600);

pub(super) struct Chat {
    composer: Entity<InputState>,
    player_input: Entity<InputState>,
    player_focus: EditorFocus,
    keyboard_focus: gpui_kit::FocusHandle,
    pane_focus: gpui_kit::FocusHandle,
    medals_focus: gpui_kit::FocusHandle,
    selection_focus: gpui_kit::FocusHandle,
    shield_input: Entity<InputState>,
    timeline: ChatList,
    session: RoomSession,
    _subscriptions: [Subscription; 3],
}

struct ChatList {
    state: ListState,
    ids: Vec<usize>,
}

impl ChatList {
    fn new() -> Self {
        let state = ListState::new(0, ListAlignment::Bottom, px(160.));
        state.set_follow_mode(FollowMode::Tail);
        Self { state, ids: Vec::new() }
    }

    fn sync(&mut self, ids: Vec<usize>) {
        if self.ids == ids {
            return;
        }
        let removed = ids
            .first()
            .and_then(|first| self.ids.iter().position(|id| id == first))
            .unwrap_or_default();
        let shared = self.ids[removed..].iter().zip(&ids).take_while(|(a, b)| a == b).count();
        if removed != 0 {
            self.state.splice(0..removed, 0);
        }
        self.state.splice(shared..self.state.item_count(), ids.len() - shared);
        if ids.is_empty() {
            self.state.set_follow_mode(FollowMode::Tail);
        }
        self.ids = ids;
    }
}

enum ChatPost {
    Sidebar { draft: String, reply: Option<ReplyTo> },
    Player(String),
    Emote(String),
}

impl ChatPost {
    fn outgoing(&self) -> OutgoingDanmaku<'_> {
        match self {
            Self::Sidebar { draft, reply } => {
                OutgoingDanmaku::Text { message: draft.trim(), reply: reply.as_ref() }
            }
            Self::Player(draft) => OutgoingDanmaku::Text { message: draft.trim(), reply: None },
            Self::Emote(unique) => OutgoingDanmaku::Emote(unique),
        }
    }
}

#[derive(Default)]
struct RoomSession {
    room: Option<NonZeroU64>,
    pane: Option<Pane>,
    selected: Option<Selection>,
    reply: Option<(DanmakuSender, ReplyTo)>,
    clients: Option<Clients>,
    accounts: Option<Task<()>>,
    history_update: Option<Task<()>>,
    send: Option<Task<()>>,
    send_confirmation: Option<Task<()>>,
    report: Option<Task<()>>,
    feedback: Option<String>,
    emotes: Load<Vec<LiveEmote>>,
    shields: Load<Shields>,
    shield_write: Option<Task<()>>,
    shield_input_error: Option<&'static str>,
    medals: MedalPanel,
    super_chat: Option<super_chat::Selection>,
    auto_wear_attempted: bool,
    rank: Load<Vec<RankEntry>>,
    period: RankPeriod,
    likes: Likes,
    trace: Option<Task<()>>,
    trace_feedback: Option<String>,
}

#[derive(Default)]
struct Likes {
    pending: u32,
    sending: u32,
    confirmed: Option<(u32, Task<()>)>,
    confirmation_id: usize,
    debounce: Option<Task<()>>,
    request: Option<Task<()>>,
}

struct Clients {
    main: Response<LiveClient>,
    history: Response<LiveClient>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Emotes,
    Shields,
    Medals,
    Rank,
}

enum Selection {
    Menu {
        row: usize,
        message: LiveDanmaku,
    },
    Info(LiveDanmaku),
    Report {
        message: LiveDanmaku,
        reason: Option<ReportReason>,
    },
}

#[derive(Default)]
enum Load<T> {
    #[default]
    Idle,
    Loading {
        _task: Task<()>,
    },
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        if let Self::Ready(value) = self {
            Some(value)
        } else {
            None
        }
    }

    fn needs_load(&self) -> bool {
        matches!(self, Self::Idle | Self::Failed(_))
    }
}

impl<T> From<Response<T>> for Load<T> {
    fn from(result: Response<T>) -> Self {
        match result {
            Ok(data) => Self::Ready(data),
            Err(error) => Self::Failed(error.to_string()),
        }
    }
}

#[derive(Default)]
struct MedalPanel {
    list: Load<MedalList>,
    display: Load<MedalDisplay>,
    write: Option<Task<()>>,
    read_more: Option<Task<()>>,
    more_error: Option<String>,
}

struct MedalList {
    medals: Vec<FanMedal>,
    next_page: Option<u32>,
}

impl RoomSession {
    fn main_client(&self, authenticated: bool) -> Result<(&LiveClient, NonZeroU64), String> {
        let Some(room) = self.room else {
            return Err("直播间尚未就绪".into());
        };
        let Some(clients) = &self.clients else {
            return Err("正在读取直播账号…".into());
        };
        match &clients.main {
            Ok(client) if !authenticated || client.uid().is_some() => Ok((client, room)),
            Ok(_) => Err("请先登录主账号。".into()),
            Err(error) => Err(error.to_string()),
        }
    }
}

impl Chat {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LiveView>) -> Self {
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder("输入直播弹幕…"));
        let player_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入直播弹幕…"));
        let player_events =
            cx.subscribe_in(&player_input, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => view.send_player_chat(window, cx),
                InputEvent::Focus => {
                    view.close_control_panel();
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::Change => cx.notify(),
            });
        let shield_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入关键词或用户 UID"));
        let compose_events = cx.subscribe_in(&composer, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.send_sidebar_chat(window, cx);
            }
        });
        let shield_events =
            cx.subscribe_in(&shield_input, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => view.add_shield(false, window, cx),
                InputEvent::Change => {
                    if view.chat.session.shield_input_error.take().is_some() {
                        cx.notify();
                    }
                }
                _ => {}
            });
        Self {
            composer,
            player_input,
            player_focus: EditorFocus::new(cx),
            keyboard_focus: cx.focus_handle().tab_stop(true),
            pane_focus: cx.focus_handle(),
            medals_focus: cx.focus_handle().tab_stop(true),
            selection_focus: cx.focus_handle(),
            shield_input,
            timeline: ChatList::new(),
            session: RoomSession::default(),
            _subscriptions: [compose_events, player_events, shield_events],
        }
    }

    pub(super) fn reset(&mut self, window: Option<&mut Window>, cx: &mut Context<LiveView>) {
        self.session = RoomSession::default();
        self.timeline = ChatList::new();
        if let Some(window) = window {
            self.composer.update(cx, |input, cx| input.set_value("", window, cx));
            self.player_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.shield_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(super) fn shields(&self) -> Option<&Shields> {
        self.session.shields.ready()
    }
}

impl LiveView {
    pub(super) fn start_chat(&mut self, room: NonZeroU64, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.session.room == Some(room) {
            return;
        }
        self.chat.reset(Some(window), cx);
        self.chat.session.room = Some(room);
        let api = ui_core::services::application(cx);
        self.chat.session.accounts = Some(Self::chat_request(
            window,
            cx,
            move || {
                Ok(Clients {
                    main: api.live_client(Purpose::Main),
                    history: api.live_client(Purpose::History),
                })
            },
            |view, clients, window, cx| {
                view.chat.session.accounts.take();
                view.chat.session.clients = clients.ok();
                if view
                    .chat
                    .session
                    .clients
                    .as_ref()
                    .and_then(|accounts| accounts.main.as_ref().ok())
                    .and_then(|client| client.uid())
                    .is_some()
                {
                    view.load_shields(window, cx);
                    view.load_medal_list(None, window, cx);
                    view.maybe_auto_wear(window, cx);
                }
                if let Some(pane) = view.chat.session.pane {
                    view.load_pane(pane, window, cx);
                }
                view.sync_trace(window, cx);
            },
        ));
    }

    pub(super) fn refresh_history(
        &mut self,
        room: NonZeroU64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_trace();
        if self.chat.session.clients.is_none() {
            self.chat.reset(Some(window), cx);
            self.start_chat(room, window, cx);
            return;
        }
        let api = ui_core::services::application(cx);
        self.chat.session.history_update = Some(Self::chat_request(
            window,
            cx,
            move || api.live_client(Purpose::History),
            |view, history, window, cx| {
                view.chat.session.history_update.take();
                if let Some(clients) = &mut view.chat.session.clients {
                    clients.history = history;
                }
                view.sync_trace(window, cx);
            },
        ));
    }

    fn chat_request<T: Send + 'static>(
        window: &Window,
        cx: &mut Context<Self>,
        request: impl FnOnce() -> Response<T> + Send + 'static,
        complete: impl FnOnce(&mut Self, Response<T>, &mut Window, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        cx.spawn_in(window, async move |view, cx| {
            let result = cx.background_executor().spawn(async move { request() }).await;
            let _ = view.update_in(cx, |view, window, cx| {
                complete(view, result, window, cx);
                cx.notify();
            });
        })
    }

    fn main_client(&mut self, authenticated: bool) -> Option<(LiveClient, NonZeroU64)> {
        match self.chat.session.main_client(authenticated) {
            Ok((client, room)) => Some((client.clone(), room)),
            Err(message) => {
                self.chat.session.feedback = Some(message);
                None
            }
        }
    }

    pub(super) fn editing_player_chat(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.chat.player_focus.editing(&self.chat.player_input, window, cx)
    }

    pub(super) fn focus_player_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_control_panel();
        if self.chat.session.main_client(true).is_ok() {
            self.chat.player_input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(&self.chat.player_focus.scope, cx);
        }
        self.show_controls(window, cx);
        cx.notify();
    }

    pub(super) fn dismiss_player_chat(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.editing_player_chat(window, cx) {
            return false;
        }
        self.chat.player_focus.restore(&self.focus, window, cx);
        cx.notify();
        true
    }

    pub(super) fn chat_region(&self) -> &gpui_kit::FocusHandle {
        &self.chat.keyboard_focus
    }

    pub(super) fn chat_composer_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.chat.composer.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(super) fn focus_chat_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.session.pane == Some(Pane::Rank) {
            self.toggle_chat_pane(Pane::Rank, window, cx);
        }
        self.chat.composer.update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn dismiss_chat_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.chat.session.pane.filter(|pane| *pane != Pane::Rank) else {
            return false;
        };
        if pane != Pane::Emotes && !self.chat.pane_focus.contains_focused(window, cx) {
            return false;
        }
        self.toggle_chat_pane(pane, window, cx);
        true
    }

    pub(super) fn dismiss_chat_message(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.chat.session.report.is_some() || self.chat.session.selected.take().is_none() {
            return false;
        }
        if self.chat.selection_focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
        true
    }

    fn send_player_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.chat.player_input.read(cx);
        if !input.is_composing() {
            self.send_chat(ChatPost::Player(input.value().to_string()), window, cx);
        }
    }

    fn send_sidebar_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.chat.composer.read(cx).value().to_string();
        let reply = self.chat.session.reply.as_ref().map(|(_, reply)| reply.clone());
        self.send_chat(ChatPost::Sidebar { draft, reply }, window, cx);
    }

    fn send_chat(&mut self, post: ChatPost, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.session.send.is_some()
            || matches!(post.outgoing(), OutgoingDanmaku::Text { message: "", .. })
        {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            cx.notify();
            return;
        };
        let player = matches!(post, ChatPost::Player(_));
        if !player {
            self.chat.session.feedback = None;
            self.chat.session.send_confirmation = None;
        }
        self.chat.session.send = Some(Self::chat_request(
            window,
            cx,
            move || {
                client.send(room, post.outgoing())?;
                Ok(post)
            },
            move |view, result, window, cx| {
                view.chat.session.send.take();
                match result {
                    Ok(post) => view.chat_sent(post, window, cx),
                    Err(error) if player => view.player_hint(error.to_string(), window, cx),
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }

    fn chat_sent(&mut self, post: ChatPost, window: &mut Window, cx: &mut Context<Self>) {
        match post {
            ChatPost::Player(draft) => {
                if self.chat.player_input.read(cx).value().as_ref() == draft {
                    self.chat
                        .player_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    self.dismiss_player_chat(window, cx);
                }
                self.player_hint("已发送", window, cx);
                return;
            }
            ChatPost::Sidebar { draft, .. } if self.chat.composer.read(cx).value().as_ref() == draft => {
                self.chat
                    .composer
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.chat.session.reply = None;
                if self.chat_composer_focused(window, cx) {
                    self.return_from_chat(window, cx);
                }
            }
            _ => {}
        }
        self.chat.session.send_confirmation = Some(cx.spawn(async |view, cx| {
            cx.background_executor().timer(SEND_CONFIRMATION_DURATION).await;
            let _ = view.update(cx, |view, cx| {
                view.chat.session.send_confirmation = None;
                cx.notify();
            });
        }));
    }

    fn mention(&mut self, message: &LiveDanmaku, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.session.send.is_none() {
            if let Some(sender) = message.sender.clone() {
                let reply = ReplyTo { uid: sender.uid, id: message.id.clone() };
                self.chat.session.reply = Some((sender, reply));
                self.chat.session.selected = None;
                self.chat.composer.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn report_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Selection::Report { message, reason: Some(reason) }) = &self.chat.session.selected
        else {
            return;
        };
        if self.chat.session.report.is_some() {
            return;
        }
        let report = message.clone();
        let reason = *reason;
        let Some((client, room)) = self.main_client(true) else {
            cx.notify();
            return;
        };
        self.chat.session.feedback = None;
        self.chat.session.report = Some(Self::chat_request(
            window,
            cx,
            move || client.report(room, &report, reason),
            |view, result, window, cx| {
                view.chat.session.report.take();
                match result {
                    Ok(()) => {
                        view.dismiss_chat_message(window, cx);
                        window.push_notification("举报已提交", cx);
                    }
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }

    fn like_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.main_client(true).is_none() {
            if let Some(message) = self.chat.session.feedback.take() {
                window.push_notification(message, cx);
                cx.notify();
            }
            return;
        }
        self.chat.session.feedback = None;
        let likes = &mut self.chat.session.likes;
        likes.pending = likes.pending.saturating_add(1);
        likes.debounce = Some(cx.spawn_in(window, async |view, cx| {
            cx.background_executor().timer(Duration::from_millis(800)).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.chat.session.likes.debounce.take();
                view.flush_likes(window, cx);
            });
        }));
        cx.notify();
    }

    fn flush_likes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let likes = &self.chat.session.likes;
        if likes.request.is_some() || likes.debounce.is_some() || likes.pending == 0 {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        let anchor = self.info.as_ref().and_then(|info| info.anchor);
        let likes = &mut self.chat.session.likes;
        let count = std::mem::take(&mut likes.pending);
        likes.sending = count;
        likes.request = Some(cx.spawn_in(window, async move |view, cx| {
            let signer = client.clone();
            let prepared = cx
                .background_executor()
                .spawn(async move { signer.prepare_like(room, anchor, count) })
                .await;
            let result = match prepared {
                Ok(prepared) => cx.background_executor().spawn(async move { prepared() }).await,
                Err(error) => Err(error),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                let likes = &mut view.chat.session.likes;
                likes.request.take();
                likes.sending = 0;
                match result {
                    Ok(()) => {
                        likes.confirmation_id = likes.confirmation_id.wrapping_add(1);
                        let clear = cx.spawn(async |view, cx| {
                            cx.background_executor().timer(LIKE_CONFIRMATION_DURATION).await;
                            let _ = view.update(cx, |view, cx| {
                                view.chat.session.likes.confirmed = None;
                                cx.notify();
                            });
                        });
                        likes.confirmed = Some((count, clear));
                    }
                    Err(error) => window.push_notification(error.to_string(), cx),
                }
                view.flush_likes(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn stop_trace(&mut self) {
        self.chat.session.trace.take();
        self.chat.session.trace_feedback = None;
    }

    pub(super) fn sync_trace(&mut self, window: &Window, cx: &mut Context<Self>) {
        let playing = matches!(&self.state, State::Active(active) if !active.paused && active.status.phase == Phase::Playing);
        if !playing {
            self.stop_trace();
            return;
        }
        if self.chat.session.trace.is_some() || self.chat.session.history_update.is_some() {
            return;
        }
        let Some(info) = &self.info else { return };
        let (Some(anchor), Some(area)) = (info.anchor, info.area) else {
            return;
        };
        let Some(Ok(client)) = self.chat.session.clients.as_ref().map(|clients| &clients.history) else {
            return;
        };
        if client.uid().is_none() {
            return;
        }
        let client = client.clone();
        let room = info.id;
        self.chat.session.trace = Some(cx.spawn_in(window, async move |view, cx| {
            let executor = cx.background_executor().clone();
            let run: Response<()> = async {
                let mut trace = executor
                    .spawn(async move { client.begin_trace(room, anchor, area) })
                    .await?;
                let mut interval = None;
                loop {
                    if let Some(delay) = interval {
                        executor.timer(delay).await;
                    }
                    let pending = executor.spawn(async move { trace.prepare() }).await?;
                    let (next, delay) = executor.spawn(async move { pending() }).await?;
                    trace = next;
                    interval = Some(delay);
                }
            }
            .await;
            if let Err(error) = run {
                let _ = view.update(cx, |view, cx| {
                    view.chat.session.trace_feedback = Some(format!("观看上报失败。{error}"));
                    cx.notify();
                });
            }
        }));
    }
}

#[cfg(test)]
mod tests;
