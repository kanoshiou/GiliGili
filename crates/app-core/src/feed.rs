use std::{collections::HashSet, num::NonZeroU64, time::Duration};

use chrono::NaiveDate;
use http::HeaderValue;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    RequestError, VideoCard,
    accounts::{Buvid, LoginMethod},
    links::{Bvid, VideoId},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    App,
    #[default]
    Web,
    Desktop,
}

impl Source {
    pub fn for_account(method: Option<LoginMethod>) -> Self {
        match method {
            Some(LoginMethod::App) => Self::Desktop,
            Some(LoginMethod::Cookie) | None => Self::Web,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::App => "App 端",
            Self::Web => "Web 端",
            Self::Desktop => "桌面端",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageRequest {
    Initial,
    Refresh(u32),
    More(u32),
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum CardTarget {
    Video(VideoId),
    Season(#[serde(with = "target_url")] Url),
    Dynamic(#[serde(with = "target_url")] Url),
}

mod target_url {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use url::Url;

    pub(super) fn serialize<S: Serializer>(url: &Url, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(url)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Url, D::Error> {
        Url::parse(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Card {
    pub target: CardTarget,
    pub title: String,
    pub cover: Option<String>,
    pub owner: String,
    pub owner_id: Option<NonZeroU64>,
    pub aid: Option<NonZeroU64>,
    pub cid: Option<NonZeroU64>,
    pub duration: Option<u64>,
    pub views: Option<u64>,
    pub danmaku: Option<u64>,
    pub likes: Option<u64>,
    pub published: Option<i64>,
    pub category: Option<String>,
    pub reason: Option<String>,
    pub badge: Option<String>,
    pub followed: bool,
    pub app_feedback: Option<AppFeedback>,
}

impl Card {
    pub fn bvid(&self) -> Option<Bvid> {
        match &self.target {
            CardTarget::Video(VideoId::Bv(bvid)) => Some(bvid.clone()),
            CardTarget::Video(VideoId::Av(aid)) => Bvid::from_aid(*aid),
            _ => None,
        }
    }

    pub fn preview(&self) -> Option<VideoCard> {
        Some(VideoCard {
            bvid: self.bvid()?,
            title: self.title.clone(),
            owner: self.owner.clone(),
            owner_id: self.owner_id,
            cover: self.cover.clone(),
            duration: self.duration.map(Duration::from_secs),
            views: self.views,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Page {
    pub cards: Vec<Card>,
    pub next: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RankCategory {
    #[default]
    All,
    Anime,
    Guochuang,
    Douga,
    Music,
    Dance,
    Game,
    Knowledge,
    Tech,
    Sports,
    Car,
    Food,
    Animal,
    Kichiku,
    Fashion,
    Ent,
    Cinephile,
    Documentary,
    Movie,
    Tv,
    Variety,
}

impl RankCategory {
    pub const ALL: [Self; 21] = [
        Self::All,
        Self::Anime,
        Self::Guochuang,
        Self::Douga,
        Self::Music,
        Self::Dance,
        Self::Game,
        Self::Knowledge,
        Self::Tech,
        Self::Sports,
        Self::Car,
        Self::Food,
        Self::Animal,
        Self::Kichiku,
        Self::Fashion,
        Self::Ent,
        Self::Cinephile,
        Self::Documentary,
        Self::Movie,
        Self::Tv,
        Self::Variety,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全站",
            Self::Anime => "番剧",
            Self::Guochuang => "国创相关",
            Self::Douga => "动画",
            Self::Music => "音乐",
            Self::Dance => "舞蹈",
            Self::Game => "游戏",
            Self::Knowledge => "知识",
            Self::Tech => "科技",
            Self::Sports => "运动",
            Self::Car => "汽车",
            Self::Food => "美食",
            Self::Animal => "动物",
            Self::Kichiku => "鬼畜",
            Self::Fashion => "时尚",
            Self::Ent => "娱乐",
            Self::Cinephile => "影视",
            Self::Documentary => "纪录片",
            Self::Movie => "电影",
            Self::Tv => "剧集",
            Self::Variety => "综艺",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct WeeklyIssue {
    pub number: u32,
    pub name: String,
    #[serde(default)]
    pub subject: String,
    pub dates: Option<WeeklyIssueDates>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WeeklyIssueDates {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AppFeedback {
    pub goto: String,
    pub id: NonZeroU64,
    pub reasons: Vec<FeedbackReason>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FeedbackReason {
    pub label: String,
    pub kind: FeedbackKind,
    pub id: NonZeroU64,
    pub extend: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum FeedbackKind {
    Dislike,
    Report,
}

pub trait Feeds {
    fn recommendations(
        &self,
        source: Source,
        request: PageRequest,
        cookie: Option<&HeaderValue>,
        access_key: Option<&str>,
        buvid: Option<&Buvid>,
    ) -> Result<Page, RequestError>;

    fn popular_page(&self, page: u32, cookie: Option<&HeaderValue>) -> Result<Page, RequestError>;

    fn classics(&self, page: u32, cookie: Option<&HeaderValue>) -> Result<Page, RequestError>;

    fn ranking_cards(
        &self,
        category: RankCategory,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Card>, RequestError>;

    fn weekly_issues(&self, cookie: Option<&HeaderValue>) -> Result<Vec<WeeklyIssue>, RequestError>;

    fn weekly(&self, number: u32, cookie: Option<&HeaderValue>) -> Result<Vec<Card>, RequestError>;

    fn related_cards(
        &self,
        bvid: &Bvid,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Card>, RequestError>;
}

pub trait FeedActions {
    fn app_feedback(
        &self,
        access_key: &str,
        feedback: &AppFeedback,
        reason: &FeedbackReason,
        undo: bool,
    ) -> Result<(), RequestError>;

    fn web_dislike(&self, access_key: &str, aid: NonZeroU64, undo: bool) -> Result<(), RequestError>;

    fn watch_later(&self, cookie: &HeaderValue, csrf: &str, id: &VideoId) -> Result<(), RequestError>;

    fn block_creator(
        &self,
        cookie: &HeaderValue,
        csrf: &str,
        uid: NonZeroU64,
    ) -> Result<(), RequestError>;

    fn blocked_creators(&self, cookie: &HeaderValue) -> Result<HashSet<NonZeroU64>, RequestError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_weekly_issue_without_subject_still_deserializes() {
        let issue: WeeklyIssue =
            serde_json::from_str(r#"{"number":402,"name":"第402期","dates":null}"#).unwrap();
        assert_eq!(issue.number, 402);
        assert!(issue.subject.is_empty());
    }
}
