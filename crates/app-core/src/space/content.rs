use crate::{
    comments::Picture,
    links::{LinkTarget, VideoId},
};
use std::{num::NonZeroU64, time::Duration};

use chrono::{DateTime, Utc};
mod profile;
pub use profile::{Live, Medal, Profile, Reservation, SpaceTab, Tab};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ContentKind {
    Dynamics,
    Videos,
    ChargingVideos,
    Collections,
    Articles,
    ArticleCollections,
    Audio,
    Comics,
    RecentCoins,
    RecentLikes,
    Favorites,
    FavoriteSubscriptions,
    Bangumi,
    Courses,
}

impl ContentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dynamics => "动态",
            Self::Videos => "视频",
            Self::ChargingVideos => "充电专属",
            Self::Collections => "全部合集与列表",
            Self::Articles => "图文",
            Self::ArticleCollections => "专栏文集",
            Self::Audio => "音频",
            Self::Comics => "漫画",
            Self::RecentCoins => "最近投币的视频",
            Self::RecentLikes => "最近点赞的视频",
            Self::Favorites => "收藏夹",
            Self::FavoriteSubscriptions => "收藏与订阅",
            Self::Bangumi => "番剧",
            Self::Courses => "课堂",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CollectionId {
    Season(NonZeroU64),
    Series(NonZeroU64),
    Article(NonZeroU64),
    Favorite(NonZeroU64),
    SubscribedSeason(NonZeroU64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub page: u64,
    pub offset: Option<String>,
}

impl Cursor {
    pub fn next(page: u64, offset: Option<String>) -> Self {
        Self { page: page + 1, offset }
    }
}

pub struct ContentPage {
    pub items: Vec<ContentItem>,
    pub next: Option<Cursor>,
}

impl ContentPage {
    pub fn done(items: Vec<ContentItem>) -> Self {
        Self { items, next: None }
    }

    pub fn numbered(items: Vec<ContentItem>, page: u64, more: bool) -> Self {
        Self {
            items,
            next: more.then(|| Cursor::next(page, None)),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ContentItem {
    pub article_id: Option<NonZeroU64>,
    pub title: String,
    pub description: String,
    pub image: Option<String>,
    pub target: ItemTarget,
    pub video_metadata: Option<VideoMetadata>,
    pub dynamic_video: Option<VideoId>,
    pub pictures: Vec<Picture>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VideoMetadata {
    pub duration: Option<Duration>,
    pub views: Option<u64>,
    pub published_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum ItemTarget {
    Link(LinkTarget),
    Collection(CollectionId),
    None,
}
