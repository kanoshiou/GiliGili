use std::{num::NonZeroU64, path::Path, time::Duration};

use chrono::{DateTime, Utc};
use http::HeaderValue;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    Episode, RequestError,
    links::{FavoriteFolderLink, LinkTarget},
    pgc::FollowStatus,
    pgc_browse::BrowseKind,
    video::VideoAccount,
};

pub const PAGE_SIZE: u64 = 20;
pub const MANUAL_SORT_LIMIT: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FavoriteScope {
    All(NonZeroU64),
    Folder(NonZeroU64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FavoriteOrder {
    #[default]
    Added,
    Views,
    Published,
}

impl FavoriteOrder {
    pub const ALL: [Self; 3] = [Self::Added, Self::Views, Self::Published];

    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "最近收藏",
            Self::Views => "最多播放",
            Self::Published => "最近投稿",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubscriptionId {
    Folder(NonZeroU64),
    Season(NonZeroU64),
}

#[derive(Clone)]
pub struct Subscription {
    pub id: SubscriptionId,
    pub folder: Folder,
    pub available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ResourceId {
    pub id: NonZeroU64,
    pub kind: ResourceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ResourceKind {
    Video,
    Audio,
    Episode,
    Other(u32),
}

impl ResourceId {
    pub fn video(id: NonZeroU64) -> Self {
        Self { id, kind: ResourceKind::Video }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Folder {
    pub id: NonZeroU64,
    pub owner: Option<NonZeroU64>,
    pub title: String,
    pub intro: String,
    pub cover: Option<String>,
    pub media_count: u64,
    pub contains_video: bool,
    pub subscribed: Option<bool>,
    pub default_folder: bool,
    pub public: bool,
}

impl Folder {
    pub fn is_default(&self) -> bool {
        self.default_folder
    }

    pub fn is_public(&self) -> bool {
        self.public
    }

    pub fn capacity(&self) -> u64 {
        if self.is_default() { 50_000 } else { 1_000 }
    }

    pub fn is_full(&self) -> bool {
        self.media_count >= self.capacity()
    }

    pub fn link(&self) -> Url {
        FavoriteFolderLink(self.id).to_url()
    }
}

pub enum FolderChange {
    Save(Folder),
    Delete(NonZeroU64),
    Sort(Vec<NonZeroU64>),
}

impl FolderChange {
    pub fn apply(&self, folders: &mut Vec<Folder>) {
        match self {
            Self::Save(saved) => match folders.iter_mut().find(|folder| folder.id == saved.id) {
                Some(folder) => {
                    folder.title.clone_from(&saved.title);
                    folder.intro.clone_from(&saved.intro);
                    folder.cover.clone_from(&saved.cover);
                    folder.public = saved.public;
                }
                None => folders.push(saved.clone()),
            },
            Self::Delete(id) => folders.retain(|folder| folder.id != *id),
            Self::Sort(order) => {
                folders.sort_by_cached_key(|folder| {
                    order.iter().position(|id| *id == folder.id).unwrap_or(order.len())
                });
            }
        }
    }
}

pub struct FolderDraft {
    pub title: String,
    pub intro: String,
    pub cover: Option<String>,
    pub public: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct FavoriteResource {
    pub owner_id: Option<NonZeroU64>,
    pub id: Option<ResourceId>,
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub target: Option<LinkTarget>,
    pub duration: Option<Duration>,
    pub added_at: Option<DateTime<Utc>>,
    pub views: Option<u64>,
}

impl FavoriteResource {
    pub fn episode(self) -> Option<Episode> {
        let LinkTarget::Video(link) = self.target? else {
            return None;
        };
        Some(Episode {
            cover: self.cover,
            cid: None,
            link,
            title: self.title,
            duration: self.duration,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct FavoritePage {
    pub complete: bool,
    pub total: Option<u64>,
    pub items: Vec<FavoriteResource>,
    pub info: Option<Folder>,
    pub has_more: bool,
}

impl FavoritePage {
    pub fn complete(&self) -> bool {
        self.complete
    }

    pub fn page(mut self, page: u64) -> Self {
        if self.complete {
            let offset = page.saturating_sub(1).saturating_mul(PAGE_SIZE);
            self.has_more = offset.saturating_add(PAGE_SIZE) < self.items.len() as u64;
            self.items = self
                .items
                .into_iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .take(PAGE_SIZE as usize)
                .collect();
            self.complete = false;
        }
        self
    }
}

pub struct SubscriptionPage {
    pub items: Vec<Subscription>,
    pub has_more: bool,
}

#[derive(Clone, Copy)]
pub enum Transfer {
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FavoriteCategory {
    Pgc(BrowseKind, FollowStatus),
    Articles,
    Notes(NoteKind),
    Topics,
    Courses,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Private,
    Published,
}

#[derive(Clone, Copy)]
pub enum FavoriteEntryTarget {
    Pgc { season: NonZeroU64, status: FollowStatus },
    Article(NonZeroU64),
    Note { kind: NoteKind, id: NonZeroU64 },
    Topic(NonZeroU64),
    Course(NonZeroU64),
}

pub struct FavoriteEntry {
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub link: Option<LinkTarget>,
    pub action: Option<FavoriteEntryTarget>,
}

pub struct FavoriteEntryPage {
    pub items: Vec<FavoriteEntry>,
    pub has_more: bool,
}

pub trait Favorites {
    fn favorite_folders(
        &self,
        owner: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Vec<Folder>, RequestError>;

    fn owned_favorite_folders(
        &self,
        owner: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Vec<Folder>, RequestError>;

    fn is_favorite_subscription(
        &self,
        account: &VideoAccount<'_>,
        target: SubscriptionId,
    ) -> Result<bool, RequestError>;

    fn favorite_page(
        &self,
        scope: FavoriteScope,
        keyword: &str,
        order: FavoriteOrder,
        page: u64,
        cookie: Option<&HeaderValue>,
    ) -> Result<FavoritePage, RequestError>;

    fn favorite_subscriptions(
        &self,
        owner: NonZeroU64,
        page: u64,
        cookie: &HeaderValue,
    ) -> Result<SubscriptionPage, RequestError>;

    fn subscribed_season_page(
        &self,
        id: NonZeroU64,
        page: u64,
        cookie: Option<&HeaderValue>,
    ) -> Result<FavoritePage, RequestError>;

    fn save_favorite_folder(
        &self,
        account: &VideoAccount<'_>,
        folder: Option<&Folder>,
        draft: FolderDraft,
    ) -> Result<Folder, RequestError>;

    fn upload_favorite_cover(
        &self,
        account: &VideoAccount<'_>,
        path: &Path,
    ) -> Result<String, RequestError>;

    fn delete_favorite_folder(
        &self,
        account: &VideoAccount<'_>,
        folder: NonZeroU64,
    ) -> Result<(), RequestError>;

    fn clean_favorite_folder(
        &self,
        account: &VideoAccount<'_>,
        folder: NonZeroU64,
    ) -> Result<(), RequestError>;

    fn sort_favorite_folders(
        &self,
        account: &VideoAccount<'_>,
        folders: &[NonZeroU64],
    ) -> Result<(), RequestError>;

    fn sort_favorite_resources(
        &self,
        account: &VideoAccount<'_>,
        folder: NonZeroU64,
        order: &[ResourceId],
    ) -> Result<(), RequestError>;

    fn set_favorite_resources(
        &self,
        account: &VideoAccount<'_>,
        resources: &[ResourceId],
        add: &[NonZeroU64],
        remove: &[NonZeroU64],
    ) -> Result<(), RequestError>;

    fn transfer_favorite_resources(
        &self,
        account: &VideoAccount<'_>,
        operation: Transfer,
        source: NonZeroU64,
        destination: NonZeroU64,
        resources: &[ResourceId],
    ) -> Result<(), RequestError>;

    fn set_favorite_subscription(
        &self,
        account: &VideoAccount<'_>,
        id: SubscriptionId,
        subscribed: bool,
    ) -> Result<(), RequestError>;

    fn share_favorite_folder(
        &self,
        account: &VideoAccount<'_>,
        folder: NonZeroU64,
        text: &str,
    ) -> Result<(), RequestError>;
}

pub trait FavoriteCategories {
    fn favorite_entries(
        &self,
        category: FavoriteCategory,
        page: u64,
        owner: NonZeroU64,
        cookie: &HeaderValue,
        csrf: Option<&str>,
    ) -> Result<FavoriteEntryPage, RequestError>;

    fn remove_favorite_entry(
        &self,
        account: &VideoAccount<'_>,
        entry: FavoriteEntryTarget,
    ) -> Result<(), RequestError>;

    fn delete_notes(
        &self,
        account: &VideoAccount<'_>,
        kind: NoteKind,
        ids: &[NonZeroU64],
    ) -> Result<(), RequestError>;
}
