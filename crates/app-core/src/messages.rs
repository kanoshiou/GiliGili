use crate::{
    RequestError,
    accounts::Account,
    comments::Emote,
    links::LinkTarget,
    dynamics::{AlbumId, Person},
};
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
mod notice;
mod settings;
pub use notice::*;
pub use settings::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ConversationId {
    Direct(NonZeroU64),
    Group(NonZeroU64),
}

impl ConversationId {
    pub fn direct(uid: NonZeroU64) -> Self {
        Self::Direct(uid)
    }

    pub fn uid(self) -> NonZeroU64 {
        match self {
            Self::Direct(uid) | Self::Group(uid) => uid,
        }
    }

    pub fn is_direct(self) -> bool {
        matches!(self, Self::Direct(_))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SessionGroup(pub i32);

impl SessionGroup {
    pub const MAIN: Self = Self(1);

    pub const UNFOLLOWED: Self = Self(2);

    pub const STRANGER: Self = Self(3);

    pub const DUSTBIN: Self = Self(4);

    pub const GROUP: Self = Self(5);

    pub const AI: Self = Self(7);

    pub const CUSTOMER: Self = Self(8);

    pub fn title(self) -> &'static str {
        match self {
            Self::MAIN => "私信",
            Self::UNFOLLOWED => "未关注人消息",
            Self::STRANGER => "陌生人消息",
            Self::DUSTBIN => "疑似不良消息",
            Self::GROUP => "我的应援团",
            Self::AI => "AI 消息",
            Self::CUSTOMER => "客服消息",
            _ => "会话分组",
        }
    }
}

#[derive(Clone, Debug)]
pub struct InboxCursor {
    pub group: SessionGroup,
    pub owner: NonZeroU64,
    pub position: InboxPosition,
}

#[derive(Debug)]
pub struct Inbox {
    pub entries: Vec<InboxEntry>,
    pub next: Option<InboxCursor>,
    pub menu: InboxMenu,
}

#[derive(Clone, Debug)]
pub enum InboxEntry {
    Conversation(Conversation),
    Group {
        group: SessionGroup,
        title: String,
        preview: String,
        avatar: Option<String>,
        unread: u64,
    },
    Link {
        title: String,
        preview: String,
        avatar: Option<String>,
        unread: u64,
        target: MessageTarget,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageTarget {
    Conversation(ConversationId),
    Notices(NoticeKind),
    FanGroupAssistant,
    Content(LinkTarget),
    Web(url::Url),
}

impl MessageTarget {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.contains(['\\', ' ']) || input.chars().any(char::is_control) {
            return None;
        }
        if let Some(path) = input.strip_prefix("bilibili://im/") {
            let path = path.split(['?', '#']).next()?.trim_end_matches('/');
            if path == "group/assistant" {
                return Some(Self::FanGroupAssistant);
            }
            let uid = crate::links::number(path.strip_prefix("chat/personal/")?)?;
            return Some(Self::Conversation(ConversationId::Direct(uid)));
        }
        if let Some(target) = LinkTarget::parse_app_url(input).or_else(|| LinkTarget::from_web(input)) {
            return Some(Self::Content(target));
        }
        let (_, address) = input.split_once("://")?;
        if address.starts_with('/') {
            return None;
        }
        let url = url::Url::parse(input).ok()?;
        (matches!(url.scheme(), "https" | "http")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(Self::Web(url))
    }
}

#[derive(Clone, Debug)]
pub struct AssistantCursor {
    pub owner: NonZeroU64,
    pub sequence: NonZeroU64,
}

#[derive(Debug)]
pub struct AssistantPage {
    pub messages: Vec<AssistantMessage>,
    pub next: Option<AssistantCursor>,
}

#[derive(Debug)]
pub struct AssistantMessage {
    pub timestamp: u64,
    pub body: MessageBody,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InboxMenu {
    pub read_all: bool,
    pub clear: bool,
    pub settings: bool,
    pub contacts: bool,
}

#[derive(Clone, Debug)]
pub struct Conversation {
    pub id: ConversationId,
    pub name: String,
    pub avatar: Option<String>,
    pub preview: String,
    pub unread: u64,
    pub pinned: bool,
    pub muted: bool,
    pub timestamp: u64,
}

#[derive(Clone, Debug)]
pub struct HistoryCursor {
    pub id: ConversationId,
    pub owner: NonZeroU64,
    pub sequence: NonZeroU64,
}

#[derive(Debug)]
pub struct ReadReceipt {
    pub id: ConversationId,
    pub owner: NonZeroU64,
    pub sequence: NonZeroU64,
}

#[derive(Debug)]
pub struct History {
    pub messages: Vec<Message>,
    pub emotes: BTreeMap<String, String>,
    pub next: Option<HistoryCursor>,
    pub receipt: Option<ReadReceipt>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub sender: Option<NonZeroU64>,
    pub timestamp: u64,
    pub body: MessageBody,
    pub conversation: ConversationId,
    pub owner: NonZeroU64,
    pub key: Option<NonZeroU64>,
}

impl Message {
    pub fn can_recall(&self, owner: NonZeroU64) -> bool {
        self.recall_key(owner).is_some()
    }

    pub fn recall_key(&self, owner: NonZeroU64) -> Option<NonZeroU64> {
        self.key.filter(|_| {
            self.owner == owner
                && self.sender == Some(owner)
                && !matches!(self.body, MessageBody::Recalled | MessageBody::System(_))
                && timestamp().saturating_sub(self.timestamp) < 120
        })
    }

    pub fn can_report(&self, owner: NonZeroU64) -> bool {
        self.report_sender(owner).is_some()
    }

    pub fn report_sender(&self, owner: NonZeroU64) -> Option<NonZeroU64> {
        self.sender.filter(|sender| {
            self.owner == owner
                && *sender != owner
                && self.key.is_some()
                && !matches!(self.body, MessageBody::Recalled | MessageBody::System(_))
        })
    }
}

#[derive(Clone, Debug)]
pub struct ServiceNotice {
    pub title: String,
    pub text: String,
    pub details: Vec<(String, String)>,
    pub actions: Vec<MessageAction>,
    pub unavailable: bool,
}

#[derive(Clone, Debug)]
pub struct MessageAction {
    pub label: String,
    pub target: MessageTarget,
}

#[derive(Clone, Debug)]
pub enum MessageBody {
    Service(ServiceNotice),
    System(Vec<SystemNoticeSegment>),
    Text(String),
    Image {
        url: String,
        width: u32,
        height: u32,
    },
    Card {
        title: String,
        description: String,
        cover: Option<String>,
        target: Option<MessageTarget>,
        expired: bool,
    },
    Recalled,
    Unsupported,
}

impl MessageBody {
    pub fn preview(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Service(notice) => {
                if notice.title.is_empty() {
                    notice.text
                } else {
                    notice.title
                }
            }
            Self::System(parts) => parts.iter().map(SystemNoticeSegment::text).collect(),
            Self::Image { .. } => "[图片]".into(),
            Self::Card { title, expired, .. } => {
                if expired {
                    "[内容已失效]".into()
                } else {
                    title
                }
            }
            Self::Recalled => "[消息已撤回]".into(),
            Self::Unsupported => "[消息]".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Outgoing {
    Text(String),
    Image(PathBuf),
    Share(ShareCard),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShareCard {
    pub title: String,
    pub description: String,
    pub cover: Option<String>,
    pub url: String,
    pub source: ShareSource,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShareSource {
    Video(NonZeroU64),
    Season(NonZeroU64),
    Dynamic,
    Article(NonZeroU64),
    Album { id: AlbumId, author: Person },
    Live,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UnreadCounts {
    pub conversations: u64,
    pub reply: u64,
    pub mention: u64,
    pub like: u64,
    pub system: u64,
}

impl UnreadCounts {
    pub fn for_notice(self, kind: NoticeKind) -> u64 {
        match kind {
            NoticeKind::Reply => self.reply,
            NoticeKind::Mention => self.mention,
            NoticeKind::Like => self.like,
            NoticeKind::System => self.system,
        }
    }
}

#[derive(Clone, Debug)]
pub enum InboxPosition {
    Web(u64),
    App(BTreeMap<i32, InboxOffset>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxOffset {
    pub normal: i64,
    pub top: i64,
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default()
}

impl crate::Application {
    pub fn message_history(
        &self,
        client: &MessagesClient,
        id: ConversationId,
        before: Option<&HistoryCursor>,
    ) -> Result<History, RequestError> {
        let mut history = client.history(id, before)?;
        let deleted = self
            .history()
            .map_err(|error| RequestError::Retryable(format!("无法打开本机聊天记录。{error}")))?
            .deleted_messages(client.owner(), id)
            .map_err(|error| RequestError::Retryable(format!("无法读取本机私信删除记录。{error}")))?;
        history
            .messages
            .retain(|message| message.key.is_none_or(|key| !deleted.contains(&key)));
        Ok(history)
    }

    pub fn delete_local_message(
        &self,
        account: NonZeroU64,
        conversation: ConversationId,
        key: NonZeroU64,
    ) -> Result<(), RequestError> {
        self.history()
            .map_err(|error| RequestError::Retryable(format!("无法打开本机聊天记录。{error}")))?
            .delete_message(account, conversation, key)
            .map_err(|error| RequestError::Retryable(format!("无法在本机删除这条私信。{error}")))
    }
}

pub type MessagesClient = Arc<dyn MessagesSession>;

pub trait MessagesSession: Send + Sync {
    fn emotes(&self) -> Result<Vec<Emote>, RequestError>;
    fn owner(&self) -> NonZeroU64;
    fn account(&self) -> &Account;
    fn history(
        &self,
        id: ConversationId,
        before: Option<&HistoryCursor>,
    ) -> Result<History, RequestError>;
    fn send(&self, id: ConversationId, message: Outgoing) -> Result<(), RequestError>;
    fn recall(&self, id: ConversationId, message: &Message) -> Result<(), RequestError>;
    fn assistant_messages(
        &self,
        cursor: Option<&AssistantCursor>,
    ) -> Result<AssistantPage, RequestError>;
    fn unread(&self) -> Result<UnreadCounts, RequestError>;
    fn notifications(
        &self,
        kind: NoticeKind,
        cursor: Option<&NoticeCursor>,
    ) -> Result<NoticePage, RequestError>;
    fn mark_notice_read(&self, notice: &Notification) -> Result<(), RequestError>;
    fn delete_notification(&self, notice: &Notification) -> Result<(), RequestError>;
    fn set_like_muted(&self, notice: &Notification, muted: bool) -> Result<(), RequestError>;
    fn like_details(
        &self,
        notice: &Notification,
        cursor: Option<&LikeCursor>,
    ) -> Result<LikePage, RequestError>;
    fn chat_settings(&self, id: ConversationId) -> Result<ChatSettings, RequestError>;
    fn set_muted(&self, id: ConversationId, muted: bool) -> Result<(), RequestError>;
    fn set_push(&self, id: ConversationId, enabled: bool) -> Result<(), RequestError>;
    fn set_blocked(&self, id: ConversationId, blocked: bool) -> Result<(), RequestError>;
    fn report(
        &self,
        id: ConversationId,
        message: Option<&Message>,
        reason: ReportReason,
        description: &str,
    ) -> Result<(), RequestError>;
    fn settings(&self) -> Result<Vec<MessagePreference>, RequestError>;
    fn set_setting(&self, preference: MessagePreference) -> Result<(), RequestError>;
    fn keywords(&self) -> Result<MessageKeywords, RequestError>;
    fn add_keyword(&self, keyword: &str) -> Result<(), RequestError>;
    fn delete_keyword(&self, keyword: &str) -> Result<(), RequestError>;
    fn inbox(&self, group: SessionGroup, cursor: Option<&InboxCursor>) -> Result<Inbox, RequestError>;
    fn mark_read(&self, id: ConversationId) -> Result<(), RequestError>;
    fn mark_history_read(&self, receipt: ReadReceipt) -> Result<(), RequestError>;
    fn conversation_unread(&self, id: ConversationId) -> Result<u64, RequestError>;
    fn mark_all_read(&self, group: SessionGroup) -> Result<(), RequestError>;
    fn clear_inbox(&self, group: SessionGroup) -> Result<(), RequestError>;
    fn set_pinned(&self, id: ConversationId, pinned: bool) -> Result<(), RequestError>;
    fn delete_conversation(&self, id: ConversationId) -> Result<(), RequestError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompts_are_never_recallable_or_reportable() {
        let owner = NonZeroU64::MIN;
        let peer = NonZeroU64::new(2).unwrap();
        let mut message = Message {
            sender: Some(owner),
            owner,
            conversation: ConversationId::Direct(peer),
            key: Some(NonZeroU64::MIN),
            timestamp: timestamp(),
            body: MessageBody::System(vec![SystemNoticeSegment::Text("系统提示".into())]),
        };
        assert!(!message.can_recall(owner));
        message.sender = Some(peer);
        assert!(!message.can_report(owner));
        message.body = MessageBody::Text("你好".into());
        assert!(message.can_report(owner));
        message.sender = Some(owner);
        assert!(message.can_recall(owner));
    }
}
