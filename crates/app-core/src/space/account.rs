use crate::RequestError;
use std::{path::Path, sync::Arc};

use serde::{Deserialize, Serialize};

pub struct Profile {
    pub fields: ProfileFields,
    pub face: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct ProfileSummary {
    pub membership: Membership,
    pub avatar: Option<String>,
    pub level: Option<u8>,
    pub coin_balance: Option<CoinBalance>,
    pub bcoin_balance: Option<CoinBalance>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Membership {
    #[default]
    Unknown,
    Inactive,
    Expired,
    Active {
        tier: MembershipTier,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum MembershipTier {
    Monthly,
    Annual,
    Other,
}

impl Membership {
    pub fn at(self, now: chrono::DateTime<chrono::Utc>) -> Self {
        match self {
            Self::Active { expires_at: Some(expires_at), .. } if expires_at <= now => Self::Expired,
            membership => membership,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "f64")]
pub struct CoinBalance(f64);

impl CoinBalance {
    pub fn new(value: f64) -> Option<Self> {
        (value.is_finite() && value >= 0.).then_some(Self(value))
    }

    pub fn is_zero(self) -> bool {
        self.0 == 0.
    }

    pub fn covers(self, amount: crate::video::CoinAmount) -> bool {
        self.0 >= f64::from(amount.count())
    }
}

impl std::fmt::Display for CoinBalance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<f64> for CoinBalance {
    type Error = &'static str;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value).ok_or("invalid coin balance")
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ProfileFields {
    pub uname: String,
    pub sign: Option<String>,
    pub birthday: Option<String>,
    pub sex: Sex,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sex {
    Male,
    Female,
    #[default]
    Private,
}

impl Sex {
    pub const ALL: [Self; 3] = [Self::Private, Self::Male, Self::Female];

    pub fn label(self) -> &'static str {
        match self {
            Self::Male => "男",
            Self::Female => "女",
            Self::Private => "保密",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrivacyKey {
    Favorites,
    Bangumi,
    Comic,
    Coins,
    Likes,
    Games,
    DressUp,
    Following,
    Fans,
    Medal,
    MedalWall,
    School,
    LiveReplay,
    ChargeVideo,
    LessonVideo,
}

impl PrivacyKey {
    pub const ALL: [Self; 15] = [
        Self::Favorites,
        Self::Bangumi,
        Self::Comic,
        Self::Coins,
        Self::Likes,
        Self::Games,
        Self::DressUp,
        Self::Following,
        Self::Fans,
        Self::Medal,
        Self::MedalWall,
        Self::School,
        Self::LiveReplay,
        Self::ChargeVideo,
        Self::LessonVideo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Favorites => "公开我的收藏",
            Self::Bangumi => "公开我的追番追剧",
            Self::Comic => "公开我的追漫",
            Self::Coins => "公开最近投币的视频",
            Self::Likes => "公开最近点赞的视频",
            Self::Games => "公开最近玩过的游戏",
            Self::DressUp => "公开拥有的粉丝装扮",
            Self::Following => "公开我的关注列表",
            Self::Fans => "公开我的粉丝列表",
            Self::Medal => "公开佩戴的粉丝勋章",
            Self::MedalWall => "勋章墙公开所有粉丝勋章",
            Self::School => "公开学校信息",
            Self::LiveReplay => "投稿列表展示直播回放",
            Self::ChargeVideo => "投稿列表展示包月充电专属视频",
            Self::LessonVideo => "投稿列表展示课堂视频",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct PrivacySetting {
    pub key: PrivacyKey,
    pub enabled: bool,
}

pub struct LoginDevice {
    pub device_name: Option<String>,
    pub is_current_device: Option<bool>,
    pub latest_login_at: Option<String>,
    pub source: Option<String>,
}

pub struct LoginRecord {
    pub ip: Option<String>,
    pub time_at: Option<String>,
    pub geo: Option<String>,
}

pub struct BalanceRecord {
    pub time: String,
    pub delta: String,
    pub reason: String,
}

pub const SUBMISSION_URL: &str = "https://member.bilibili.com/platform/upload/video/frame";

pub type OwnSpace = Arc<dyn OwnSpaceSession>;

pub trait OwnSpaceSession: Send + Sync {
    fn summary(&self) -> Result<ProfileSummary, RequestError>;
    fn profile(&self) -> Result<Profile, RequestError>;
    fn save_profile(&self, fields: &ProfileFields) -> Result<(), RequestError>;
    fn upload_avatar(&self, path: &Path) -> Result<(), RequestError>;
    fn privacy(&self) -> Result<Vec<PrivacySetting>, RequestError>;
    fn save_privacy(&self, settings: &[PrivacySetting]) -> Result<(), RequestError>;
    fn devices(&self) -> Result<Vec<LoginDevice>, RequestError>;
    fn login_history(&self) -> Result<Vec<LoginRecord>, RequestError>;
    fn coin_history(&self) -> Result<Vec<BalanceRecord>, RequestError>;
    fn experience_history(&self) -> Result<Vec<BalanceRecord>, RequestError>;
}
