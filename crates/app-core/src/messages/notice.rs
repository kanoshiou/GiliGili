use std::num::NonZeroU64;
use super::MessageTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NoticeKind {
    Reply,
    Mention,
    Like,
    System,
}

impl NoticeKind {
    pub const ALL: [Self; 4] = [Self::Reply, Self::Mention, Self::Like, Self::System];

    pub fn label(self) -> &'static str {
        match self {
            Self::Reply => "回复我的",
            Self::Mention => "@ 我的",
            Self::Like => "收到的赞",
            Self::System => "系统通知",
        }
    }
}

#[derive(Clone, Debug)]
pub struct NoticeActor {
    pub name: String,
    pub avatar: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeSubject {
    Comment,
    Dynamic,
    Video,
    #[default]
    Unknown,
}

#[derive(Clone, Debug)]
pub enum SystemNoticeSegment {
    Text(String),
    Link { label: String, target: MessageTarget },
    Unavailable(String),
}

impl SystemNoticeSegment {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Unavailable(text) | Self::Link { label: text, .. } => text,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Notification {
    pub kind: NoticeKind,
    pub actors: Vec<NoticeActor>,
    pub title: String,
    pub content: String,
    pub subject: NoticeSubject,
    pub quoted_reply: Option<String>,
    pub cover: Option<String>,
    pub system_segments: Vec<SystemNoticeSegment>,
    pub target: Option<MessageTarget>,
    pub timestamp: String,
    pub likes: u64,
    pub muted: bool,
    pub owner: NonZeroU64,
    pub id: Option<u64>,
    pub system_cursor: Option<u64>,
}

impl Notification {
    pub fn id(&self) -> Option<u64> {
        self.id.or(self.system_cursor)
    }
}

#[derive(Clone, Debug)]
pub struct NoticeCursor {
    pub kind: NoticeKind,
    pub owner: NonZeroU64,
    pub id: u64,
    pub time: Option<u64>,
}

#[derive(Debug)]
pub struct NoticePage {
    pub items: Vec<Notification>,
    pub next: Option<NoticeCursor>,
}

#[derive(Clone, Debug)]
pub struct LikeCursor {
    pub owner: NonZeroU64,
    pub card: u64,
    pub page: u64,
    pub last_mid: NonZeroU64,
}

#[derive(Debug)]
pub struct LikePage {
    pub items: Vec<LikeActor>,
    pub next: Option<LikeCursor>,
}

#[derive(Clone, Debug)]
pub struct LikeActor {
    pub uid: Option<NonZeroU64>,
    pub name: String,
    pub avatar: Option<String>,
    pub timestamp: u64,
}
