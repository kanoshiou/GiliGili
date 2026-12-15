use crate::links::LinkTarget;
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
    AllUploads,
}

impl ContentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AllUploads => "全部",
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cursor {
    pub page: u64,
    pub offset: Option<String>,
    uploads: Option<Box<[Option<Cursor>; 2]>>,
}

impl Cursor {
    pub fn next(page: u64, offset: Option<String>) -> Self {
        Self { page: page + 1, offset, uploads: None }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ContentPage {
    pub items: Vec<ContentItem>,
    pub next: Option<Cursor>,
}

impl ContentPage {
    pub fn uploads(
        cursor: Option<&Cursor>,
        mut fetch: impl FnMut(ContentKind, Option<&Cursor>) -> Result<Self, crate::RequestError>,
    ) -> Result<Self, crate::RequestError> {
        let positions = cursor
            .map(|cursor| {
                cursor
                    .uploads
                    .as_deref()
                    .ok_or_else(|| crate::RequestError::Unavailable("投稿分页位置无效。".into()))
            })
            .transpose()?;
        let mut items = Vec::new();
        let mut next = [None, None];
        for (index, kind) in [ContentKind::Videos, ContentKind::Articles].into_iter().enumerate() {
            let position = positions.and_then(|positions| positions[index].as_ref());
            if positions.is_some() && position.is_none() {
                continue;
            }
            let result = fetch(kind, position)?;
            items.extend(result.items);
            next[index] = result.next;
        }
        let next = next.iter().any(Option::is_some).then(|| Cursor {
            page: cursor.map_or(2, |cursor| cursor.page + 1),
            offset: None,
            uploads: Some(Box::new(next)),
        });
        Ok(Self { items, next })
    }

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
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VideoMetadata {
    pub creator: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploads_advance_only_the_sections_that_have_more_results() {
        let first = ContentPage::uploads(None, |kind, cursor| {
            assert!(cursor.is_none());
            Ok(ContentPage {
                items: Vec::new(),
                next: (kind == ContentKind::Articles).then(|| Cursor::next(1, Some("older".into()))),
            })
        })
        .unwrap();
        let mut requests = Vec::new();
        let second = ContentPage::uploads(first.next.as_ref(), |kind, cursor| {
            requests.push(kind);
            assert_eq!(cursor.and_then(|cursor| cursor.offset.as_deref()), Some("older"));
            Ok(ContentPage::done(Vec::new()))
        })
        .unwrap();
        assert_eq!(requests, [ContentKind::Articles]);
        assert!(second.next.is_none());
    }
}
