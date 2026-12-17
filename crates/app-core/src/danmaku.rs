mod advanced;
pub use advanced::{Advanced, Coordinate, Layer, Polyline, Trajectory};
pub mod mask;

use std::{
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::Duration,
};

use http::HeaderValue;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    RequestError,
    accounts::{Buvid, Session},
    links::Bvid,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub segments: u64,
    pub closed: bool,
    pub expressions: Vec<Expression>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expression {
    pub keywords: Vec<String>,
    pub url: Url,
    pub periods: Vec<std::ops::RangeInclusive<Duration>>,
}

impl Index {
    pub fn active_expressions(&self, position: Duration) -> impl Iterator<Item = &Expression> {
        self.expressions
            .iter()
            .filter(move |expression| expression.periods.iter().any(|period| period.contains(&position)))
    }

    pub fn preview(&self, text: &str, position: Duration) -> Option<&Url> {
        self.active_expressions(position)
            .find(|expression| expression.keywords.iter().any(|keyword| keyword == text))
            .map(|expression| &expression.url)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Picture {
    Replace(Url),
    Prefix(Url),
    Suffix(Url),
}

impl Picture {
    pub fn url(&self) -> &Url {
        match self {
            Self::Replace(url) | Self::Prefix(url) | Self::Suffix(url) => url,
        }
    }
}

pub struct SentDanmaku {
    pub id: NonZeroU64,
    pub picture: Option<Arc<Picture>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Emote { label: String, url: Arc<str> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub closed: bool,
    pub comments: Vec<Danmaku>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Danmaku {
    pub id: NonZeroU64,
    pub position: Duration,
    pub mode: Mode,
    pub font_size: Option<NonZeroU32>,
    pub color: u32,
    pub colorful: bool,
    pub likes: u64,
    pub user_hash: Option<UserHash>,
    pub text: String,
    pub advanced: Option<Arc<Advanced>>,
    pub picture: Option<Arc<Picture>>,
    pub weight: i32,
}

impl Danmaku {
    pub fn parts(&self) -> impl Iterator<Item = Part> {
        let text = || Part::Text(self.text.clone());
        let image = |url: &Url, label| Part::Emote { label, url: url.as_str().into() };
        let (first, second) = match self.picture.as_deref() {
            None => (text(), None),
            Some(Picture::Replace(url)) => (image(url, self.text.clone()), None),
            Some(Picture::Prefix(url)) => (image(url, String::new()), Some(text())),
            Some(Picture::Suffix(url)) => (text(), Some(image(url, String::new()))),
        };
        std::iter::once(first).chain(second)
    }

    pub fn display_text(&self) -> &str {
        self.advanced.as_deref().map_or(&self.text, |motion| &motion.text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct UserHash(u32);

impl UserHash {
    pub const fn new(code: u32) -> Self {
        Self(code)
    }

    pub fn from_uid(uid: NonZeroU64) -> Self {
        Self(crc32fast::hash(uid.to_string().as_bytes()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Scroll,
    Bottom,
    Top,
    Reverse,
    Advanced,
    Other(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    Scroll,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendSize {
    Small,
    Standard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendColor {
    Rgb(u32),
    Vip,
}

#[derive(Debug, Clone)]
pub struct Draft {
    pub position: Duration,
    pub text: String,
    pub mode: SendMode,
    pub size: SendSize,
    pub color: SendColor,
}

pub enum Action {
    Like(bool),
    Report { reason: i32, detail: String },
    Recall,
}

#[derive(PartialEq, Eq)]
pub enum ActionResult {
    Applied,
    AlreadyApplied,
}

pub fn segment_index(position: Duration) -> u64 {
    position.as_secs() / (6 * 60) + 1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockRule {
    Keyword(String),
    Regex(String),
    User(UserHash),
}

impl std::fmt::Display for UserHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:x}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRule {
    pub id: Option<NonZeroU64>,
    pub value: BlockRule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleChange {
    AddKeyword(String),
    AddRegex(String),
    Remove(NonZeroU64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockRules {
    pub owner: NonZeroU64,
    pub rules: Vec<AccountRule>,
    pub synced_at: std::time::SystemTime,
    pub valid_for: Duration,
}

impl BlockRules {
    pub fn changed(&self, change: &RuleChange) -> Result<Self, &'static str> {
        let mut next = self.clone();
        match change {
            RuleChange::Remove(id) => {
                let index = next
                    .rules
                    .iter()
                    .position(|rule| rule.id == Some(*id))
                    .ok_or("规则已更改，请重新选择")?;
                next.rules.remove(index);
            }
            RuleChange::AddKeyword(text) | RuleChange::AddRegex(text) => {
                if text.trim().is_empty() {
                    return Err("请输入规则内容");
                }
                let value = if matches!(change, RuleChange::AddRegex(_)) {
                    BlockRule::Regex(text.clone())
                } else {
                    BlockRule::Keyword(text.clone())
                };
                if self.rules.iter().any(|rule| rule.value == value) {
                    return Err("规则已存在");
                }
                next.rules.push(AccountRule { id: None, value });
            }
        }
        next.valid_for = Duration::ZERO;
        Ok(next)
    }

    pub fn fresh(&self) -> bool {
        self.synced_at.elapsed().is_ok_and(|age| age < self.valid_for)
    }
}

impl crate::Application {
    fn rule_session(&self, uid: NonZeroU64) -> Result<(Session, Option<Buvid>), RequestError> {
        let (session, buvid) = self.selected_session(crate::accounts::Purpose::Main)?;
        let session = session
            .filter(|session| session.account().mid == uid)
            .ok_or_else(|| RequestError::SignIn("主账号已更改。".into()))?;
        Ok((session, buvid))
    }

    pub fn change_danmaku_rule(
        &self,
        current: &BlockRules,
        change: &RuleChange,
    ) -> Result<BlockRules, RequestError> {
        let revision = self.snapshots().revision();
        let next = current
            .changed(change)
            .map_err(|message| RequestError::Unavailable(message.into()))?;
        let (session, buvid) = self.rule_session(current.owner)?;
        self.danmaku().change_block_rule(&session, buvid.as_ref(), change)?;
        crate::snapshots::danmaku_rules(current.owner).write_at(self.snapshots(), revision, &next);
        Ok(next)
    }

    pub fn refresh_danmaku_rules(&self, uid: NonZeroU64) -> Result<BlockRules, RequestError> {
        let revision = self.snapshots().revision();
        let (session, buvid) = self.rule_session(uid)?;
        let rules = self.danmaku().block_rules(&session, buvid.as_ref())?;
        crate::snapshots::danmaku_rules(uid).write_at(self.snapshots(), revision, &rules);
        Ok(rules)
    }
}

pub trait DanmakuService {
    fn change_block_rule(
        &self,
        session: &Session,
        buvid: Option<&Buvid>,
        change: &RuleChange,
    ) -> Result<(), RequestError>;

    fn block_rules(&self, session: &Session, buvid: Option<&Buvid>) -> Result<BlockRules, RequestError>;

    fn danmaku_index(
        &self,
        bvid: &Bvid,
        aid: NonZeroU64,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Index, RequestError>;

    fn danmaku_segment(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        index: u64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<Segment>, RequestError>;

    fn send_danmaku(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        draft: &Draft,
        session: &Session,
        buvid: Option<&Buvid>,
    ) -> Result<SentDanmaku, RequestError>;

    fn danmaku_action(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        id: NonZeroU64,
        action: Action,
        session: &Session,
        buvid: Option<&Buvid>,
    ) -> Result<ActionResult, RequestError>;

    fn danmaku_vip(&self, session: &Session, buvid: Option<&Buvid>) -> Result<bool, RequestError>;

    fn danmaku_mask(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<mask::Track>, RequestError>;

    fn decode_danmaku_segment(&self, bytes: &[u8]) -> Result<Segment, RequestError>;
}
