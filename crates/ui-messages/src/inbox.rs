mod render;
mod assistant;
mod text;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroU64,
    path::PathBuf,
};

use app_core::{
    RequestError,
    comments::Emote,
    messages::{
        ChatSettings, Conversation, ConversationId, HistoryCursor, Inbox, InboxCursor, InboxEntry,
        InboxMenu, Message, MessageTarget, MessagesClient, Outgoing, ReadReceipt, ReportReason,
        SessionGroup,
    },
};
use gpui_kit::{
    AppContext, Context, Entity, PathPromptOptions, ListOffset, px, Subscription, Task, Window,
    base::input::{InputEvent, InputState, TextareaState},
    component::WindowExt,
};

use ui_kit::ui::ConfirmAction;

use super::{Load, MessageEvent, MessageTab, MessagesView, Paged, Screen, input};

pub(super) struct InboxState {
    group: SessionGroup,
    title: String,
    entries: Paged<InboxEntry, InboxCursor>,
    shortcuts: Vec<Peer>,
    removed_through: HashMap<ConversationId, u64>,
    matches: Option<Vec<usize>>,
    filter: Option<(Entity<InputState>, Subscription)>,
    menu: Option<InboxMenu>,
    request: Option<Task<()>>,
    read_request: Option<InboxRead>,
    loaded: bool,
    chat: Option<Chat>,
}

impl Default for InboxState {
    fn default() -> Self {
        Self {
            group: SessionGroup::MAIN,
            title: "会话".into(),
            entries: Paged::default(),
            shortcuts: Vec::new(),
            removed_through: HashMap::new(),
            matches: None,
            filter: None,
            menu: None,
            request: None,
            read_request: None,
            loaded: false,
            chat: None,
        }
    }
}

impl InboxState {
    pub(super) fn needs_load(&self) -> bool {
        !self.loaded && self.request.is_none()
    }

    fn complete_page(&mut self, result: Result<Inbox, RequestError>, first_page: bool) {
        self.request = None;
        self.matches = None;
        self.loaded = true;
        let result = result.map(|mut page| {
            if first_page {
                self.menu = Some(page.menu);
            }
            Self::filter_removed(&mut page.entries, &self.removed_through);
            let mut seen: HashSet<_> = self
                .entries
                .items
                .iter()
                .filter_map(|entry| match entry {
                    InboxEntry::Conversation(chat) => Some(chat.id),
                    _ => None,
                })
                .collect();
            page.entries.retain(|entry| match entry {
                InboxEntry::Conversation(chat) => seen.insert(chat.id),
                InboxEntry::Link {
                    title,
                    avatar,
                    target: MessageTarget::Conversation(id),
                    ..
                } => {
                    if !self.shortcuts.iter().any(|peer| peer.id == *id) {
                        self.shortcuts.push(Peer {
                            id: *id,
                            name: title.clone(),
                            avatar: avatar.clone(),
                        });
                    }
                    false
                }
                InboxEntry::Link { target: MessageTarget::FanGroupAssistant, .. } => false,
                _ => true,
            });
            self.shortcuts.retain(|peer| !seen.contains(&peer.id));
            (page.entries, page.next)
        });
        self.entries.complete(result, false);
        self.fill_chat_peer();
    }

    fn fill_chat_peer(&mut self) {
        let Some(chat) = self.chat.as_mut() else { return };
        if let Some(peer) = self.entries.items.iter().find_map(|entry| match entry {
            InboxEntry::Conversation(conversation) if conversation.id == chat.peer.id => {
                Some(conversation)
            }
            _ => None,
        }) {
            if peer.avatar.is_some() {
                chat.peer.avatar.clone_from(&peer.avatar);
            }
            if !peer.name.is_empty() && peer.name != peer.id.uid().to_string() {
                chat.peer.name.clone_from(&peer.name);
            }
        }
    }

    fn conversation_timestamp(&self, id: ConversationId) -> Option<u64> {
        self.entries
            .items
            .iter()
            .filter_map(|entry| match entry {
                InboxEntry::Conversation(conversation) if conversation.id == id => {
                    Some(conversation.timestamp)
                }
                _ => None,
            })
            .max()
    }

    fn remove_conversation(&mut self, id: ConversationId, timestamp: Option<u64>) {
        if let Some(timestamp) = timestamp.or_else(|| self.conversation_timestamp(id)) {
            let cutoff = self.removed_through.entry(id).or_insert(timestamp);
            *cutoff = (*cutoff).max(timestamp);
            self.matches = None;
            Self::filter_removed(&mut self.entries.items, &self.removed_through);
        }
        if self.chat.as_ref().is_some_and(|chat| chat.peer.id == id) {
            self.chat = None;
        }
        if let Some(read) = &mut self.read_request
            && read.target == Some(id)
        {
            read.target = None;
        }
    }

    fn filter_removed(entries: &mut Vec<InboxEntry>, removed_through: &HashMap<ConversationId, u64>) {
        entries.retain(|entry| match entry {
            InboxEntry::Conversation(conversation) => removed_through
                .get(&conversation.id)
                .is_none_or(|cutoff| conversation.timestamp > *cutoff),
            _ => true,
        });
    }

    fn complete_read(&mut self) -> Option<ConversationId> {
        self.read_request.take().and_then(|read| read.target)
    }
}

struct InboxRead {
    target: Option<ConversationId>,
    _task: Task<()>,
}

#[derive(Clone)]
pub(super) struct Peer {
    id: ConversationId,
    name: String,
    avatar: Option<String>,
}

impl Peer {
    pub(super) fn direct(uid: NonZeroU64, name: String, avatar: Option<String>) -> Self {
        Self { id: ConversationId::direct(uid), name, avatar }
    }

    pub(super) fn id(&self) -> ConversationId {
        self.id
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }
}

impl From<&Conversation> for Peer {
    fn from(conversation: &Conversation) -> Self {
        Self {
            id: conversation.id,
            name: conversation.name.clone(),
            avatar: conversation.avatar.clone(),
        }
    }
}

enum ChatPane {
    Messages,
    Settings(Load<ChatSettings>),
    Report {
        message: Option<Box<Message>>,
        reason: ReportReason,
        details: Entity<InputState>,
    },
}

struct Chat {
    peer: Peer,
    messages: Paged<Message, HistoryCursor>,
    history_request: Option<Task<()>>,
    receipt: Option<ReadReceipt>,
    history_emotes: BTreeMap<String, String>,
    deleted_messages: HashSet<NonZeroU64>,
    expanded: HashSet<NonZeroU64>,
    pane: ChatPane,
    settings_request: Option<Task<()>>,
    composer: Entity<TextareaState>,
    _composer_events: Subscription,
    picture: Option<PathBuf>,
    picture_prompt: Option<Task<()>>,
    emoji_open: bool,
    emotes: Option<Load<Vec<Emote>>>,
    emote_request: Option<Task<()>>,
}

#[derive(Clone, Copy)]
enum ChatAction {
    Read,
    Pin(bool),
    Mute(bool),
    Push(bool),
    Block(bool),
    Remove,
}

impl MessagesView {
    pub(super) fn load_inbox(&mut self, reset: bool, cx: &mut Context<Self>) {
        let Ok(Some(client)) = self.client.as_ref().cloned() else {
            return;
        };
        if !reset && self.inbox.request.is_some() {
            return;
        }
        let group = self.inbox.group;
        if reset {
            self.inbox.shortcuts.clear();
            self.inbox.matches = None;
        }
        let cursor = self.inbox.entries.begin(reset);
        let first_page = cursor.is_none();
        self.inbox.request = Some(Self::fetch(
            cx,
            client,
            move |client| client.inbox(group, cursor.as_ref()),
            move |view, result, cx| {
                view.inbox.complete_page(result, first_page);
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn open_group(&mut self, group: SessionGroup, title: String, cx: &mut Context<Self>) {
        self.change_screen(Screen::Inbox, cx);
        if self.inbox.group != group {
            self.inbox.filter = None;
        }
        self.inbox.group = group;
        self.inbox.title = title;
        self.inbox.menu = None;
        self.inbox.chat = None;
        self.load_inbox(true, cx);
    }

    pub(super) fn open_target(
        &mut self,
        target: &MessageTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from_inbox = self.screen.tab() == MessageTab::Inbox;
        match target {
            MessageTarget::Conversation(id) => {
                let peer = self
                    .inbox
                    .shortcuts
                    .iter()
                    .find(|peer| peer.id == *id)
                    .cloned()
                    .unwrap_or_else(|| Peer { id: *id, name: id.uid().to_string(), avatar: None });
                self.open_chat(peer, window, cx);
            }
            MessageTarget::FanGroupAssistant => {
                self.change_screen(Screen::Assistant(Paged::default()), cx);
                if self.inbox.needs_load() {
                    self.load_inbox(true, cx);
                }
                self.load_assistant(true, cx);
            }
            MessageTarget::Notices(kind) => {
                return cx.emit(MessageEvent::SelectTab(MessageTab::Notices(*kind)));
            }
            MessageTarget::Content(link) => return cx.emit(MessageEvent::OpenContent(link.clone())),
            MessageTarget::Web(url) => return cx.emit(MessageEvent::Open(url.to_string())),
        }
        if !from_inbox {
            cx.emit(MessageEvent::SelectTab(MessageTab::Inbox));
        }
    }

    pub(super) fn load_assistant(&mut self, reset: bool, cx: &mut Context<Self>) {
        let (Screen::Assistant(page), Ok(Some(client))) =
            (&mut self.screen, self.client.as_ref().cloned())
        else {
            return;
        };
        if !reset && self.page_request.is_some() {
            return;
        }
        let cursor = page.begin(reset);
        self.page_request = Some(Self::fetch(
            cx,
            client,
            move |client| client.assistant_messages(cursor.as_ref()),
            |view, result, cx| {
                view.page_request = None;
                if let Screen::Assistant(page) = &mut view.screen {
                    page.complete(result.map(|response| (response.messages, response.next)), false);
                    cx.notify();
                }
            },
        ));
        cx.notify();
    }

    pub fn message_user(
        &mut self,
        uid: NonZeroU64,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inbox.group != SessionGroup::MAIN {
            self.open_group(SessionGroup::MAIN, "会话".into(), cx);
        }
        self.open_chat(Peer::direct(uid, name, None), window, cx);
    }

    pub(super) fn open_chat(&mut self, peer: Peer, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.screen, super::Screen::Contacts(_)) && self.inbox.group != SessionGroup::MAIN {
            self.open_group(SessionGroup::MAIN, "会话".into(), cx);
        }
        self.open_inbox(cx);
        if let Some(chat) = self.inbox.chat.as_ref().filter(|chat| chat.peer.id == peer.id) {
            if !matches!(chat.pane, ChatPane::Messages) {
                self.close_chat_pane(cx);
            }
            self.load_history(true, cx);
            return;
        }
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("输入私信…")
        });
        let composer_events =
            cx.subscribe_in(&composer, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => view.send_chat(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
        self.inbox.chat = Some(Chat {
            peer,
            messages: Paged::default(),
            history_request: None,
            receipt: None,
            history_emotes: BTreeMap::new(),
            deleted_messages: HashSet::new(),
            expanded: HashSet::new(),
            pane: ChatPane::Messages,
            settings_request: None,
            composer,
            _composer_events: composer_events,
            picture: None,
            picture_prompt: None,
            emoji_open: false,
            emotes: None,
            emote_request: None,
        });
        self.inbox.fill_chat_peer();
        self.load_history(true, cx);
    }

    pub(super) fn load_history(&mut self, reset: bool, cx: &mut Context<Self>) {
        let (Some(chat), Ok(Some(client))) = (self.inbox.chat.as_mut(), self.client.as_ref().cloned())
        else {
            return;
        };
        if !reset && chat.history_request.is_some() {
            return;
        }
        let id = chat.peer.id;
        if reset {
            chat.receipt = None;
        }
        let api = ui_core::services::application(cx);
        let cursor = chat.messages.begin(reset);
        let older = cursor.is_some();
        chat.history_request = Some(Self::fetch(
            cx,
            client,
            move |client| api.message_history(client, id, cursor.as_ref()),
            move |view, result, cx| {
                let Some(chat) = view.inbox.chat.as_mut() else {
                    return;
                };
                chat.history_request = None;
                let result = result.map(|mut history| {
                    history.messages.retain(|message| {
                        message.key.is_none_or(|key| !chat.deleted_messages.contains(&key))
                    });
                    if let Some(receipt) = history.receipt {
                        chat.receipt = Some(receipt);
                    }
                    chat.history_emotes.extend(history.emotes);
                    (history.messages, history.next)
                });
                let added = older
                    .then(|| result.as_ref().ok().map(|(rows, _)| rows.len()))
                    .flatten();
                if chat.messages.complete(result, true) {
                    if let Some(added) = added {
                        if chat.messages.rows.logical_scroll_top().item_ix == 0 {
                            chat.messages
                                .rows
                                .scroll_to(ListOffset { item_ix: added + 1, offset_in_item: px(0.) });
                        }
                    } else {
                        chat.messages.rows.scroll_to_end();
                    }
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    pub(super) fn acknowledge_displayed_chat(&mut self, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let (Some(chat), Ok(Some(client)), None) =
            (&mut self.inbox.chat, self.client.as_ref(), &self.inbox.read_request)
        else {
            return;
        };
        if !matches!(chat.pane, ChatPane::Messages) {
            return;
        }
        let Some(receipt) = chat.receipt.take() else {
            return;
        };
        let id = chat.peer.id;
        let composer = chat.composer.entity_id();
        let group = self.inbox.group;
        let task = Self::fetch(
            cx,
            client.clone(),
            move |client| {
                client.mark_history_read(receipt)?;
                Ok(client.conversation_unread(id))
            },
            move |view, result, cx| {
                if view.inbox.complete_read() != Some(id) {
                    cx.notify();
                    return;
                }
                if result.is_ok() {
                    if view.inbox.group == group && view.inbox.request.take().is_some() {
                        view.load_inbox(false, cx);
                    }
                    view.refresh_unread(cx);
                }
                let show_feedback = view.work.is_none()
                    && matches!(view.screen, super::Screen::Inbox)
                    && view.inbox.chat.as_ref().is_some_and(|chat| {
                        chat.composer.entity_id() == composer && matches!(chat.pane, ChatPane::Messages)
                    });
                match result {
                    Ok(Ok(unread)) => {
                        for entry in &mut view.inbox.entries.items {
                            if let InboxEntry::Conversation(conversation) = entry
                                && conversation.id == id
                            {
                                conversation.unread = unread;
                            }
                        }
                    }
                    Ok(Err(error)) if show_feedback => {
                        view.feedback = Some(format!("刷新会话未读数失败。{error}"));
                    }
                    Err(error) if show_feedback => {
                        view.feedback = Some(format!("标记已读失败。{error}"));
                    }
                    _ => {}
                }
                cx.notify();
            },
        );
        self.inbox.read_request = Some(InboxRead { target: Some(id), _task: task });
    }

    fn choose_picture(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.inbox.chat.as_mut() else {
            return;
        };
        if self.work.is_some() || chat.picture_prompt.is_some() {
            return;
        }
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择要发送的图片".into()),
        });
        chat.picture_prompt = Some(cx.spawn(async move |view, cx| {
            let paths = response.await;
            let _ = view.update(cx, |view, cx| {
                let Some(chat) = &mut view.inbox.chat else {
                    return;
                };
                chat.picture_prompt = None;
                match paths {
                    Ok(Ok(Some(paths))) => chat.picture = paths.into_iter().next(),
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => view.feedback = Some(error.to_string()),
                    Err(_) => view.feedback = Some("无法打开文件选择器。".into()),
                }
                cx.notify();
            });
        }));
    }

    fn toggle_emotes(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.inbox.chat.as_mut() else {
            return;
        };
        chat.emoji_open = !chat.emoji_open;
        if chat.emoji_open && !matches!(chat.emotes, Some(Load::Ready(_) | Load::Loading)) {
            self.load_emotes(cx);
        }
        cx.notify();
    }

    fn load_emotes(&mut self, cx: &mut Context<Self>) {
        let (Some(chat), Ok(Some(client))) = (self.inbox.chat.as_mut(), self.client.as_ref().cloned())
        else {
            return;
        };
        chat.emotes = Some(Load::Loading);
        chat.emote_request = Some(Self::fetch(
            cx,
            client,
            |client| client.emotes(),
            |view, result, cx| {
                if let Some(chat) = &mut view.inbox.chat {
                    chat.emote_request = None;
                    chat.emotes = Some(result.into());
                    cx.notify();
                }
            },
        ));
        cx.notify();
    }

    fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = &self.inbox.chat else { return };
        if !matches!(chat.pane, ChatPane::Messages) {
            return;
        }
        let id = chat.peer.id;
        let text = chat.composer.read(cx).value();
        let picture = chat.picture.clone();
        let outgoing = if let Some(path) = picture.as_ref() {
            Outgoing::Image(path.clone())
        } else if !text.trim().is_empty() {
            Outgoing::Text(text.trim().to_owned())
        } else {
            return;
        };
        self.run(
            window,
            cx,
            move |client| client.send(id, outgoing),
            move |view, window, cx| {
                if let Some(chat) = &mut view.inbox.chat
                    && chat.peer.id == id
                {
                    if let Some(picture) = picture {
                        if chat.picture.as_ref() == Some(&picture) {
                            chat.picture = None;
                        }
                    } else if chat.composer.read(cx).value() == text {
                        chat.composer.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    chat.emoji_open = false;
                    view.load_history(true, cx);
                }
                view.load_inbox(true, cx);
            },
        );
    }

    fn act_on_chat(
        &mut self,
        id: ConversationId,
        action: ChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = move |client: &MessagesClient| match action {
            ChatAction::Read => client.mark_read(id),
            ChatAction::Pin(pinned) => client.set_pinned(id, pinned),
            ChatAction::Mute(muted) => client.set_muted(id, muted),
            ChatAction::Push(push) => client.set_push(id, push),
            ChatAction::Block(blocked) => client.set_blocked(id, blocked),
            ChatAction::Remove => client.delete_conversation(id),
        };
        let finish = move |view: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            if let Some(chat) = &view.inbox.chat
                && chat.peer.id == id
                && matches!(chat.pane, ChatPane::Settings(_))
            {
                view.load_chat_settings(cx);
            }
            view.load_inbox(true, cx);
            view.refresh_unread(cx);
        };
        match action {
            ChatAction::Remove => {
                let timestamp = self.inbox.conversation_timestamp(id);
                self.confirm(
                    ("删除这条会话？", None),
                    ConfirmAction::Danger("删除会话"),
                    window,
                    cx,
                    request,
                    move |view, _, cx| {
                        view.inbox.remove_conversation(id, timestamp);
                        view.refresh_unread(cx);
                    },
                );
            }
            ChatAction::Block(true) => self.confirm(
                ("拉黑这个聊天对象？", Some("此操作会更新当前账号在哔哩哔哩的黑名单。")),
                ConfirmAction::Primary("拉黑"),
                window,
                cx,
                request,
                finish,
            ),
            _ => self.run(window, cx, request, finish),
        }
    }

    fn act_on_group(&mut self, clear: bool, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.inbox.group;
        let finish = move |view: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            if view.inbox.group == group {
                if clear {
                    view.inbox.chat = None;
                }
                view.load_inbox(true, cx);
            }
            view.refresh_unread(cx);
        };
        if clear {
            self.confirm(
                ("清空此列表的所有会话？", None),
                ConfirmAction::Danger("清空会话"),
                window,
                cx,
                move |client| client.clear_inbox(group),
                finish,
            );
        } else {
            self.run(window, cx, move |client| client.mark_all_read(group), finish);
        }
    }

    fn load_chat_settings(&mut self, cx: &mut Context<Self>) {
        let (Some(chat), Ok(Some(client))) = (self.inbox.chat.as_mut(), self.client.as_ref().cloned())
        else {
            return;
        };
        let id = chat.peer.id;
        chat.pane = ChatPane::Settings(Load::Loading);
        chat.settings_request = Some(Self::fetch(
            cx,
            client,
            move |client| client.chat_settings(id),
            |view, result, cx| {
                if let Some(chat) = &mut view.inbox.chat
                    && matches!(chat.pane, ChatPane::Settings(_))
                {
                    chat.settings_request = None;
                    chat.pane = ChatPane::Settings(result.into());
                    cx.notify();
                }
            },
        ));
        cx.notify();
    }

    fn close_chat_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = &mut self.inbox.chat {
            chat.settings_request = None;
            chat.pane = ChatPane::Messages;
            chat.messages.rows.scroll_to_end();
            cx.notify();
        }
    }

    fn delete_local_message(
        &mut self,
        owner: NonZeroU64,
        id: ConversationId,
        key: NonZeroU64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let api = ui_core::services::application(cx);
        self.confirm(
            (
                "删除这条私信？",
                Some("这条消息将从此设备的聊天记录中移除。B 站及其他设备仍可查看。"),
            ),
            ConfirmAction::Danger("删除"),
            window,
            cx,
            move |client| {
                if client.owner() != owner {
                    return Err(RequestError::Unavailable("当前账号已切换。".into()));
                }
                api.delete_local_message(owner, id, key)
            },
            move |view, _, _| {
                if let Some(chat) = view.inbox.chat.as_mut().filter(|chat| chat.peer.id == id) {
                    chat.deleted_messages.insert(key);
                    chat.expanded.remove(&key);
                    let mut position = 1;
                    chat.messages.items.retain(|message| {
                        if message.key == Some(key) {
                            chat.messages.rows.splice(position..position + 1, 0);
                            false
                        } else {
                            position += 1;
                            true
                        }
                    });
                }
            },
        );
    }

    fn recall_message(
        &mut self,
        id: ConversationId,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm(
            ("撤回这条私信？", None),
            ConfirmAction::Danger("撤回"),
            window,
            cx,
            move |client| client.recall(id, &message),
            move |view, _, cx| {
                if view.inbox.chat.as_ref().is_some_and(|chat| chat.peer.id == id) {
                    view.load_history(true, cx);
                }
                view.load_inbox(true, cx);
            },
        );
    }

    fn open_report(&mut self, message: Option<Message>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = &mut self.inbox.chat {
            chat.settings_request = None;
            chat.pane = ChatPane::Report {
                message: message.map(Box::new),
                reason: ReportReason::Spam,
                details: input("补充说明", window, cx),
            };
            cx.notify();
        }
    }

    fn submit_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chat {
            peer,
            pane: ChatPane::Report { message, reason, details },
            ..
        }) = &self.inbox.chat
        else {
            return;
        };
        let id = peer.id;
        let message = message.clone();
        let reason = *reason;
        let details = details.read(cx).value().trim().to_owned();
        if reason == ReportReason::Other && details.is_empty() {
            self.set_feedback(Some("请填写举报说明。".into()), cx);
            return;
        }
        self.run(
            window,
            cx,
            move |client| client.report(id, message.as_deref(), reason, &details),
            move |view, window, cx| {
                if view.inbox.chat.as_ref().is_some_and(|chat| {
                    chat.peer.id == id && matches!(chat.pane, ChatPane::Report { .. })
                }) {
                    view.close_chat_pane(cx);
                }
                window.push_notification("已提交举报", cx);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::messages::InboxPosition;

    fn page(entries: &[(ConversationId, u64)]) -> Inbox {
        Inbox {
            entries: entries
                .iter()
                .map(|&(id, timestamp)| {
                    InboxEntry::Conversation(Conversation {
                        id,
                        name: String::new(),
                        avatar: None,
                        preview: String::new(),
                        unread: 0,
                        pinned: false,
                        muted: false,
                        timestamp,
                    })
                })
                .collect(),
            next: None,
            menu: InboxMenu::default(),
        }
    }

    fn visible_conversations(inbox: &InboxState) -> Vec<(ConversationId, u64)> {
        inbox
            .entries
            .items
            .iter()
            .filter_map(|entry| match entry {
                InboxEntry::Conversation(conversation) => {
                    Some((conversation.id, conversation.timestamp))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn real_conversations_replace_shortcuts_across_pages_without_losing_metadata() {
        let id = ConversationId::Direct(NonZeroU64::MIN);
        let later = ConversationId::Direct(NonZeroU64::new(2).unwrap());
        let shortcut = |target| InboxEntry::Link {
            title: "快捷入口".into(),
            preview: String::new(),
            avatar: None,
            unread: 0,
            target,
        };
        let mut initial = page(&[(id, 123)]);
        let InboxEntry::Conversation(chat) = &mut initial.entries[0] else {
            panic!()
        };
        chat.pinned = true;
        chat.unread = 3;
        initial.entries.extend([
            shortcut(MessageTarget::Conversation(id)),
            shortcut(MessageTarget::FanGroupAssistant),
            shortcut(MessageTarget::Conversation(later)),
            shortcut(MessageTarget::Conversation(later)),
        ]);
        let mut state = InboxState::default();
        state.complete_page(Ok(initial), true);
        assert_eq!(state.entries.items.len(), 1);
        assert_eq!(state.shortcuts.len(), 1);
        assert_eq!(state.shortcuts[0].id, later);
        state.complete_page(Ok(page(&[(id, 122), (later, 120)])), false);
        assert!(state.shortcuts.is_empty());
        assert_eq!(visible_conversations(&state), [(id, 123), (later, 120)]);
        assert!(
            matches!(&state.entries.items[0], InboxEntry::Conversation(chat) if chat.pinned && chat.unread == 3)
        );
    }

    #[test]
    fn paging_preserves_the_viewport_and_the_status_row() {
        let mut rows = Paged::<usize, usize>::default();
        rows.complete(Ok(((20..40).collect(), Some(20))), true);
        rows.rows.scroll_to(ListOffset { item_ix: 8, offset_in_item: px(7.) });
        rows.complete(Ok(((0..20).collect(), None)), true);
        let top = rows.rows.logical_scroll_top();
        assert_eq!(rows.items[top.item_ix - 1], 27);
        assert_eq!(top.offset_in_item, px(7.));
        assert_eq!(rows.rows.item_count(), 41);
        rows.begin(true);
        assert_eq!(rows.rows.item_count(), 1);
        rows.rows.scroll_to(Default::default());
        rows.complete(Ok(((0..10).collect(), Some(10))), false);
        assert_eq!(rows.rows.logical_scroll_top().item_ix, 0);
        rows.rows.scroll_to(ListOffset { item_ix: 10, offset_in_item: px(0.) });
        rows.complete(Ok(((10..30).collect(), None)), false);
        assert_eq!(rows.rows.logical_scroll_top().item_ix, 10);
        assert_eq!(rows.rows.item_count(), 31);
    }

    #[test]
    fn deleted_conversation_stays_hidden_until_a_new_message() {
        let removed = ConversationId::Direct(NonZeroU64::MIN);
        let unrelated = ConversationId::Group(removed.uid());
        let mut inbox = InboxState::default();
        let mut initial = page(&[(removed, 100), (unrelated, 90)]);
        initial.next = Some(InboxCursor {
            group: SessionGroup::MAIN,
            owner: NonZeroU64::MIN,
            position: InboxPosition::Web(90),
        });
        inbox.complete_page(Ok(initial), true);

        let clicked = inbox.conversation_timestamp(removed);
        inbox.remove_conversation(removed, clicked);
        assert_eq!(visible_conversations(&inbox), [(unrelated, 90)]);

        assert!(matches!(
            inbox.entries.begin(false),
            Some(InboxCursor { position: InboxPosition::Web(90), .. })
        ));
        inbox.complete_page(Ok(page(&[(removed, 99)])), false);
        assert_eq!(visible_conversations(&inbox), [(unrelated, 90)]);

        assert!(inbox.entries.begin(true).is_none());
        inbox.complete_page(Ok(page(&[(removed, 100), (unrelated, 90)])), true);
        assert_eq!(visible_conversations(&inbox), [(unrelated, 90)]);

        inbox.complete_page(Ok(page(&[(removed, 101)])), false);
        assert_eq!(visible_conversations(&inbox), [(unrelated, 90), (removed, 101)]);
    }

    #[test]
    fn deletion_does_not_hide_a_new_message_received_during_the_request() {
        let id = ConversationId::Direct(NonZeroU64::MIN);
        let mut inbox = InboxState::default();
        inbox.complete_page(Ok(page(&[(id, 100)])), true);
        let clicked = inbox.conversation_timestamp(id);
        inbox.entries.begin(true);
        inbox.complete_page(Ok(page(&[(id, 101)])), true);

        inbox.remove_conversation(id, clicked);
        assert_eq!(visible_conversations(&inbox), [(id, 101)]);

        inbox.complete_page(Ok(page(&[(id, 100)])), false);
        assert_eq!(visible_conversations(&inbox), [(id, 101)]);
    }

    #[test]
    fn deletion_ignores_the_removed_chats_read_result_without_freeing_the_slot() {
        let id = ConversationId::Direct(NonZeroU64::MIN);
        let other = ConversationId::Group(id.uid());
        let mut inbox = InboxState::default();
        let read = |target| InboxRead { target: Some(target), _task: Task::ready(()) };

        inbox.read_request = Some(read(other));
        inbox.remove_conversation(id, None);
        assert_eq!(inbox.complete_read(), Some(other));

        inbox.read_request = Some(read(id));
        inbox.remove_conversation(id, None);
        assert!(inbox.read_request.is_some());
        assert_eq!(inbox.complete_read(), None);
        assert!(inbox.read_request.is_none());
    }
}
