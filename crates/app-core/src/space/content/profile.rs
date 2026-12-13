use super::{CollectionId, ContentItem, ContentKind};
use std::num::NonZeroU64;
use url::Url;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Profile {
    pub uid: NonZeroU64,
    pub name: String,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub description: String,
    pub level: Option<u8>,
    pub following: Option<u64>,
    pub followers: Option<u64>,
    pub tabs: Vec<Tab>,
    pub default_tab: Option<SpaceTab>,
    pub previews: Vec<(ContentKind, Vec<ContentItem>)>,
    pub live: Option<Live>,
    pub reservations: Vec<Reservation>,
    pub medals_visible: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Tab {
    pub kind: SpaceTab,
    pub sections: Vec<ContentKind>,
    pub collections: Vec<(String, CollectionId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SpaceTab {
    Home,
    Dynamics,
    Uploads,
    Favorites,
    Bangumi,
    Courses,
}

impl SpaceTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "主页",
            Self::Dynamics => "动态",
            Self::Uploads => "投稿",
            Self::Favorites => "收藏",
            Self::Bangumi => "番剧",
            Self::Courses => "课堂",
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Live {
    pub room: NonZeroU64,
    pub title: String,
    pub online: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Reservation {
    pub title: String,
    pub time: Option<String>,
    pub url: Option<Url>,
}

#[derive(Clone)]
pub struct Medal {
    pub creator: Option<String>,
    pub avatar: Option<String>,
    pub name: String,
    pub level: u32,
    pub user: Option<NonZeroU64>,
}
