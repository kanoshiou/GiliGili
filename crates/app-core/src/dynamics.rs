use std::{collections::BTreeSet, num::NonZeroU64, ops::RangeInclusive, path::Path, time::Duration};

use chrono::Utc;
use http::HeaderValue;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    RequestError,
    accounts::Session,
    comments::{Picture, Subject},
    links::{ALBUM_HOST, PageOrigin, number},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DynamicId(pub NonZeroU64);

impl DynamicId {
    pub fn url(self) -> Url {
        PageOrigin::Web.with_path(&format!("opus/{}", self.0))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AlbumId(pub NonZeroU64);

impl AlbumId {
    pub const QUERY_TYPE: &str = "2";

    pub fn from_url(url: &Url) -> Option<Self> {
        if url.host_str()? != ALBUM_HOST
            || !url
                .query_pairs()
                .any(|(key, value)| key == "type" && value == Self::QUERY_TYPE)
        {
            return None;
        }
        number(url.path().trim_matches('/')).map(Self)
    }

    pub fn url(self) -> Url {
        let mut url = PageOrigin::Album.with_path(&self.0.to_string());
        url.query_pairs_mut().append_pair("type", Self::QUERY_TYPE);
        url
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DetailTarget {
    Dynamic(DynamicId),
    Album(AlbumId),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Person {
    pub id: NonZeroU64,
    pub name: String,
    pub avatar: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FollowedAuthor {
    pub person: Person,
    pub has_update: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Topic {
    pub id: NonZeroU64,
    pub name: String,
}

impl Topic {
    pub fn url(&self) -> Url {
        let mut url = PageOrigin::Web.with_path("v/topic/detail");
        url.query_pairs_mut().append_pair("topic_id", &self.id.to_string());
        url
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    All,
    Video,
    TextAndImage,
    Forward,
    Pgc,
    Followed(NonZeroU64),
    User(NonZeroU64),
    Topic { id: NonZeroU64, sort: Option<i32> },
    FoldedTopic { id: NonZeroU64, sort: Option<i32> },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Segment {
    Text(String),
    Emoji { token: String, url: Option<String> },
    Mention(Person),
    Topic(Topic),
    Link { label: String, url: Url },
    Lottery { label: String, url: Option<Url> },
}

impl Segment {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text)
            | Self::Emoji { token: text, .. }
            | Self::Link { label: text, .. }
            | Self::Lottery { label: text, .. } => text,
            Self::Mention(person) => &person.name,
            Self::Topic(topic) => &topic.name,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Post {
    pub id: DynamicId,
    pub author: Option<Person>,
    pub published: String,
    pub published_action: Option<String>,
    pub title: String,
    pub body: Vec<Segment>,
    pub caption: Option<String>,
    pub commercial: bool,
    pub pictures: Vec<Picture>,
    pub topic: Option<Topic>,
    pub original: Option<Box<Post>>,
    pub media: Option<Media>,
    pub stats: Stats,
    pub pinned: bool,
    pub private: bool,
    pub vote: Option<NonZeroU64>,
    pub vote_title: Option<String>,
    pub reservation: Option<Reservation>,
    pub comment_subject: Option<Subject>,
    pub folded: Option<String>,
    pub folded_ids: Vec<DynamicId>,
    pub full_text_in_opus: bool,
    pub comments_closed: bool,
    pub comments_selected: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Reservation {
    pub id: NonZeroU64,
    pub title: String,
    pub time: Option<String>,
    pub participation: Option<String>,
    pub total: Option<u64>,
    pub control: ReservationControl,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum ReservationControl {
    Link { url: Url, label: String },
    Toggle(ReservationToggle),
    Unavailable(String),
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ReservationToggle {
    pub status: u32,
    pub checked_status: u32,
    pub check_label: String,
    pub uncheck_label: String,
}

impl ReservationToggle {
    pub fn reserved(&self) -> bool {
        self.status == self.checked_status
    }
}

pub struct ReservationUpdate {
    pub status: u32,
    pub total: Option<u64>,
    pub participation: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Media {
    pub owner: Option<Person>,
    pub label: String,
    pub target: Option<Url>,
    pub cover: Option<String>,
    pub kind: MediaKind,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum MediaKind {
    Video {
        duration: Option<Duration>,
        views: Option<String>,
        danmaku: Option<String>,
    },
    GameShare,
    Attachment(AttachmentKind),
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Game,
    Product,
    SupporterLottery,
    Common,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Filters {
    pub hide_commercial: bool,
    pub hidden_cards: BTreeSet<AttachmentKind>,
}

impl Filters {
    pub fn visible_media<'a>(&self, post: &'a Post) -> Option<&'a Media> {
        post.media.as_ref().filter(|media| {
            !matches!(media.kind, MediaKind::Attachment(kind) if self.hidden_cards.contains(&kind))
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Stats {
    pub likes: u64,
    pub liked: bool,
    pub comments: u64,
    pub forwards: u64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FeedItem {
    Post(Box<Post>),
    Folded(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FeedPage {
    pub items: Vec<FeedItem>,
    pub next: Option<String>,
    pub update_baseline: Option<String>,
    pub sorts: Vec<TopicSort>,
    pub default_sort: Option<i32>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TopicSort {
    pub id: i32,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct TopicDetail {
    pub topic: Topic,
    pub description: String,
    pub likes: u64,
    pub liked: bool,
    pub favorite: bool,
}

#[derive(Clone, Debug)]
pub struct Reaction {
    pub person: Person,
    pub action: String,
    pub post: Option<DynamicId>,
    pub text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Vote {
    pub title: String,
    pub options: Vec<VoteChoice>,
    pub max_choices: usize,
    pub ends_at: Option<i64>,
    pub selected: Vec<NonZeroU64>,
}

#[derive(Clone, Debug)]
pub struct VoteChoice {
    pub id: NonZeroU64,
    pub text: String,
    pub image: Option<String>,
    pub count: Option<u64>,
}

pub trait DynamicRead {
    fn dynamic_feed(
        &self,
        source: Source,
        offset: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<FeedPage, RequestError>;

    fn has_dynamic_feed_updates(
        &self,
        source: Source,
        baseline: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<bool>, RequestError>;

    fn dynamic_detail(
        &self,
        target: DetailTarget,
        cookie: Option<&HeaderValue>,
    ) -> Result<Post, RequestError>;

    fn check_dynamic_visibility(&self, id: DynamicId) -> Result<bool, RequestError>;

    fn dynamic_followed(
        &self,
        offset: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Page<FollowedAuthor>, RequestError>;

    fn dynamic_topics(
        &self,
        keyword: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Topic>, RequestError>;

    fn dynamic_topic(
        &self,
        id: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<TopicDetail, RequestError>;

    fn dynamic_reactions(
        &self,
        id: DynamicId,
        offset: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Page<Reaction>, RequestError>;

    fn dynamic_mentions(
        &self,
        keyword: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Person>, RequestError>;

    fn dynamic_vote(&self, id: NonZeroU64, cookie: Option<&HeaderValue>) -> Result<Vote, RequestError>;
}

pub trait DynamicReactions {
    fn dynamic_likes(
        &self,
        id: DynamicId,
        offset: Option<&str>,
        access_key: Option<&str>,
    ) -> Result<Page<Reaction>, RequestError>;

    fn dynamic_reposts(
        &self,
        id: DynamicId,
        offset: Option<&str>,
        access_key: Option<&str>,
    ) -> Result<Page<Reaction>, RequestError>;
}

pub fn topic_report_url(topic: &Topic) -> Url {
    let mut url = PageOrigin::Web.with_path("h5/topic-active/topic-report");
    url.query_pairs_mut()
        .append_pair("topic_id", &topic.id.to_string())
        .append_pair("topic_name", &topic.name);
    url
}

pub const TITLE_LIMIT: usize = 20;
pub const PICTURE_LIMIT: usize = 18;
pub const SCHEDULE_DELAY: RangeInclusive<i64> = 360..=604_800;
pub const OTHER_REPORT_REASON: u32 = 0;
pub const DYNAMIC_REPORT_REASONS: &[(u32, &str)] = &[
    (4, "垃圾广告"),
    (8, "引战"),
    (1, "色情"),
    (5, "人身攻击"),
    (3, "违法信息"),
    (9, "涉政谣言"),
    (10, "涉社会事件谣言"),
    (12, "虚假不实信息"),
    (13, "违法信息外链"),
    (OTHER_REPORT_REASON, "其他"),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Access {
    #[default]
    Public,
    Private,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CommentMode {
    #[default]
    Open,
    Closed,
    Selected,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Attachment {
    Vote { id: NonZeroU64, title: String },
    Reservation(NonZeroU64),
}

#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub title: String,
    pub body: Vec<Segment>,
    pub pictures: Vec<Picture>,
    pub topic: Option<Topic>,
    pub access: Access,
    pub comments: CommentMode,
    pub scheduled_at: Option<i64>,
    pub vote: Option<(NonZeroU64, String)>,
    pub reservation: Option<NonZeroU64>,
    pub repost: Option<DynamicId>,
}

#[derive(Clone, Debug)]
pub enum DynamicAction {
    Like(bool),
    Delete,
    Pin(bool),
    Access(Access),
    Report { author: NonZeroU64, reason: u32, detail: String },
}

#[derive(Clone, Copy, Debug)]
pub enum TopicAction {
    Like(bool),
    Favorite(bool),
}

impl Draft {
    pub fn validate(&self) -> Result<(), RequestError> {
        self.validate_at(Utc::now().timestamp())
    }

    fn validate_at(&self, now: i64) -> Result<(), RequestError> {
        if self.title.chars().count() > TITLE_LIMIT {
            return Err(unavailable(format!("动态标题最多 {TITLE_LIMIT} 字。")));
        }
        if self.pictures.len() > PICTURE_LIMIT {
            return Err(unavailable(format!("动态最多添加 {PICTURE_LIMIT} 张图片。")));
        }
        if self.repost.is_none()
            && self.pictures.is_empty()
            && self.vote.is_none()
            && self.reservation.is_none()
            && self
                .body
                .iter()
                .all(|segment| matches!(segment, Segment::Text(text) if text.trim().is_empty()))
        {
            return Err(unavailable("请输入动态正文或添加图片。"));
        }
        if let Some(scheduled_at) = self.scheduled_at {
            if self.access == Access::Private {
                return Err(unavailable("只有公开动态可以定时发布。"));
            }
            if !SCHEDULE_DELAY.contains(&scheduled_at.saturating_sub(now)) {
                return Err(unavailable("请选择 6 分钟后至 7 天内的发布时间。"));
            }
        }
        Ok(())
    }
}

pub trait DynamicWrite {
    fn publish_dynamic(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        draft: Draft,
    ) -> Result<Option<DynamicId>, RequestError>;

    fn edit_dynamic(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        id: DynamicId,
        draft: Draft,
    ) -> Result<(), RequestError>;

    fn upload_dynamic_picture(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        path: &Path,
    ) -> Result<Picture, RequestError>;

    fn dynamic_action(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        id: DynamicId,
        action: DynamicAction,
    ) -> Result<(), RequestError>;

    fn dynamic_topic_action(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        id: NonZeroU64,
        action: TopicAction,
    ) -> Result<(), RequestError>;
}

pub const ATTACHMENT_DELAY: RangeInclusive<i64> = 300..=7_776_000;
pub const RESERVATION_TITLE_LIMIT: usize = 14;
pub const VOTE_TITLE_LIMIT: usize = 32;
pub const VOTE_DESCRIPTION_LIMIT: usize = 100;
pub const VOTE_OPTION_LIMIT: usize = 20;
pub const VOTE_OPTIONS: RangeInclusive<usize> = 2..=20;

#[derive(Clone, Debug)]
pub struct VoteDraft {
    pub title: String,
    pub description: String,
    pub options: Vec<VoteOptionDraft>,
    pub max_choices: usize,
    pub ends_at: i64,
}

#[derive(Clone, Debug)]
pub struct VoteOptionDraft {
    pub text: String,
    pub picture: Option<Picture>,
}

#[derive(Clone, Debug)]
pub struct ReservationDraft {
    pub title: String,
    pub starts_at: i64,
    pub members_only: bool,
}

impl VoteDraft {
    pub fn validate(&self) -> Result<(), RequestError> {
        self.validate_at(Utc::now().timestamp())
    }

    pub fn validate_at(&self, now: i64) -> Result<(), RequestError> {
        if self.title.trim().is_empty() || self.title.chars().count() > VOTE_TITLE_LIMIT {
            return Err(unavailable(format!("请填写不超过 {VOTE_TITLE_LIMIT} 字的投票标题。")));
        }
        if self.description.chars().count() > VOTE_DESCRIPTION_LIMIT {
            return Err(unavailable(format!("投票说明最多 {VOTE_DESCRIPTION_LIMIT} 字。")));
        }
        if !VOTE_OPTIONS.contains(&self.options.len()) {
            return Err(unavailable(format!(
                "请添加 {} 至 {} 项投票选项。",
                VOTE_OPTIONS.start(),
                VOTE_OPTIONS.end(),
            )));
        }
        if !(1..=self.options.len()).contains(&self.max_choices) {
            return Err(unavailable("最多可选项数必须在 1 与选项数量之间。"));
        }
        let with_pictures = self.options.iter().any(|option| option.picture.is_some());
        for option in &self.options {
            if option.text.trim().is_empty() || option.text.chars().count() > VOTE_OPTION_LIMIT {
                return Err(unavailable(format!("请填写不超过 {VOTE_OPTION_LIMIT} 字的选项文字。")));
            }
            if with_pictures && option.picture.is_none() {
                return Err(unavailable("请为图片投票的每个选项添加图片。"));
            }
        }
        if !ATTACHMENT_DELAY.contains(&self.ends_at.saturating_sub(now)) {
            return Err(unavailable("请选择 5 分钟后至 90 天内的投票截止时间。"));
        }
        Ok(())
    }
}

impl ReservationDraft {
    pub fn validate(&self) -> Result<(), RequestError> {
        self.validate_at(Utc::now().timestamp())
    }

    fn validate_at(&self, now: i64) -> Result<(), RequestError> {
        if self.title.trim().is_empty() || self.title.chars().count() > RESERVATION_TITLE_LIMIT {
            return Err(unavailable(format!(
                "请填写不超过 {RESERVATION_TITLE_LIMIT} 字的直播预约标题。"
            )));
        }
        if !ATTACHMENT_DELAY.contains(&self.starts_at.saturating_sub(now)) {
            return Err(unavailable("请选择 5 分钟后至 90 天内的直播预约时间。"));
        }
        Ok(())
    }
}

pub trait DynamicAttachments {
    fn create_dynamic_vote(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        draft: VoteDraft,
    ) -> Result<NonZeroU64, RequestError>;

    fn upload_dynamic_vote_picture(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        path: &Path,
    ) -> Result<Picture, RequestError>;

    fn create_dynamic_reservation(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        draft: ReservationDraft,
    ) -> Result<NonZeroU64, RequestError>;

    fn click_dynamic_reservation(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        post: DynamicId,
        reservation: &Reservation,
    ) -> Result<ReservationUpdate, RequestError>;

    fn cast_dynamic_vote(
        &self,
        account: &Session,
        cookie: &HeaderValue,
        post: DynamicId,
        vote: NonZeroU64,
        choices: Vec<NonZeroU64>,
    ) -> Result<(), RequestError>;
}

fn unavailable(message: impl Into<String>) -> RequestError {
    RequestError::Unavailable(message.into())
}
