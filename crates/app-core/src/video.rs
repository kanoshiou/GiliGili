use crate::{RequestError, SITE, favorites::Folder, links::Bvid};
use http::HeaderValue;
use std::num::NonZeroU64;
mod insights;
pub use insights::{Note, NotePage, VideoInsights};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoTarget {
    pub bvid: Bvid,
    pub aid: NonZeroU64,
}

impl VideoTarget {
    pub fn report_url(&self) -> String {
        format!("{SITE}appeal/?avid={}", self.aid)
    }
}

pub struct VideoAccount<'a> {
    pub cookie: &'a HeaderValue,
    pub mid: NonZeroU64,
    pub csrf: Option<&'a str>,
    pub access_key: Option<&'a str>,
}

impl<'a> VideoAccount<'a> {
    pub fn csrf(&self) -> Result<&'a str, RequestError> {
        self.csrf
            .filter(|value| !value.is_empty())
            .ok_or_else(|| RequestError::SignIn("当前登录缺少 CSRF 凭据，请重新登录。".into()))
    }
}

#[derive(Clone)]
pub struct VideoStats {
    pub views: Option<u64>,
    pub danmaku: Option<u64>,
    pub replies: Option<u64>,
    pub favorites: Option<u64>,
    pub coins: Option<u64>,
    pub shares: Option<u64>,
    pub likes: Option<u64>,
}

#[derive(Clone)]
pub struct Staff {
    pub mid: Option<NonZeroU64>,
    pub name: String,
    pub role: String,
}

pub struct Tag {
    pub id: NonZeroU64,
    pub name: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Vote {
    #[default]
    None,
    Like,
    Dislike,
}

#[derive(Clone, Copy, Default)]
pub struct Relation {
    pub vote: Vote,
    pub coins: u8,
    pub favorited: bool,
    pub season_favored: Option<bool>,
}

#[derive(Clone, Copy)]
pub enum VoteAction {
    Like,
    Unlike,
    Dislike,
    Undislike,
}

impl VoteAction {
    pub fn toggle_like(vote: Vote) -> Self {
        if vote == Vote::Like {
            Self::Unlike
        } else {
            Self::Like
        }
    }

    pub fn vote(self) -> Vote {
        match self {
            Self::Like => Vote::Like,
            Self::Dislike => Vote::Dislike,
            Self::Unlike | Self::Undislike => Vote::None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum CoinAmount {
    One,
    Two,
}

impl CoinAmount {
    pub const LIMIT: u8 = Self::Two.count();

    pub const fn count(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }

    pub fn fits(self, submitted: u8) -> bool {
        self.count() <= Self::LIMIT.saturating_sub(submitted)
    }
}

pub struct TripleOutcome {
    pub liked: bool,
    pub coined: bool,
    pub favorited: bool,
    pub coins_added: Option<u8>,
}

impl Relation {
    pub fn tripled(self) -> bool {
        self.vote == Vote::Like && self.coins > 0 && self.favorited
    }
}

pub trait VideoActions {
    fn video_tags(&self, bvid: &Bvid, cookie: Option<&HeaderValue>) -> Result<Vec<Tag>, RequestError>;

    fn video_online_total(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<String, RequestError>;

    fn video_relation(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
    ) -> Result<Relation, RequestError>;

    fn set_video_vote(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
        action: VoteAction,
    ) -> Result<(), RequestError>;

    fn coin_video(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
        amount: CoinAmount,
        also_like: bool,
    ) -> Result<Option<bool>, RequestError>;

    fn triple_video(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
    ) -> Result<TripleOutcome, RequestError>;

    fn video_folders(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
    ) -> Result<Vec<Folder>, RequestError>;

    fn set_video_folders(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
        add: &[NonZeroU64],
        remove: &[NonZeroU64],
    ) -> Result<(), RequestError>;

    fn watch_video_later(
        &self,
        target: &VideoTarget,
        account: &VideoAccount<'_>,
    ) -> Result<(), RequestError>;
}
