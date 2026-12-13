use app_core::favorites::Favorites;
pub(super) use app_core::space::content::*;

mod entries;
mod profile;
mod rpc;

use std::num::NonZeroU64;

use serde::Deserialize;

use super::{RequestError, SpaceClient};
use crate::bilibili::{
    dynamics::FEATURES as DYNAMIC_FEATURES,
    favorites::{FavoriteOrder, FavoritePage, FavoriteResource, FavoriteScope, PAGE_SIZE},
    links::LinkTarget,
};

use self::entries::{
    ArticleCollectionEntry, ArticleEntry, AudioEntry, CourseEntry, FavoriteEntry, OpusEntry, VideoEntry,
    article_collection, favorite, season, video,
};

const APP_PARAMS: [(&str, &str); 8] = [
    ("build", "8430300"),
    ("version", "8.43.0"),
    ("c_locale", "zh_CN"),
    ("s_locale", "zh_CN"),
    ("channel", "master"),
    ("mobi_app", "android"),
    ("platform", "android"),
    ("statistics", r#"{"appId":1,"platform":3,"version":"8.43.0","abtest":""}"#),
];
const WEB_LOCATION: &str = "333.1387";
const AV_PAGE_SIZE: u64 = 20;
const COLUMN_PAGE_SIZE: u64 = 10;
const COLLECTION_PAGE_SIZE: u64 = 30;

impl SpaceClient {
    pub fn content(
        &self,
        uid: NonZeroU64,
        kind: ContentKind,
        keyword: &str,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError> {
        let mid = uid.to_string();
        let page = cursor.map_or(1, |cursor| cursor.page);
        let offset = cursor.and_then(|cursor| cursor.offset.as_deref()).unwrap_or_default();
        let keyword = keyword.trim();
        match kind {
            ContentKind::AllUploads => {
                ContentPage::uploads(cursor, |kind, position| self.content(uid, kind, keyword, position))
            }
            ContentKind::Dynamics | ContentKind::Articles => {
                if kind == ContentKind::Articles && keyword.is_empty() {
                    return self.opus(&mid, page, offset);
                }
                let filter = if kind == ContentKind::Articles {
                    app_core::dynamics::Source::TextAndImage
                } else {
                    app_core::dynamics::Source::User(uid)
                };
                let result = self.dynamics(uid, keyword, page, offset, filter)?;
                Ok(ContentPage {
                    items: result.items.into_iter().filter_map(entries::post_item).collect(),
                    next: result.next.map(|offset| Cursor::next(page, Some(offset))),
                })
            }
            ContentKind::Videos if !keyword.is_empty() => self.search_videos(uid, keyword, page),
            ContentKind::Videos
            | ContentKind::ChargingVideos
            | ContentKind::Bangumi
            | ContentKind::Comics => self.native_archive(&mid, kind, page, offset),
            ContentKind::Collections => self.collections(&mid, page),
            ContentKind::ArticleCollections => self.article_collections(&mid),
            ContentKind::Audio => {
                let data: AudioPage = self.get(
                    "/audio/music-service/web/song/upper",
                    &[
                        ("uid", &mid),
                        ("pn", &page.to_string()),
                        ("ps", &AV_PAGE_SIZE.to_string()),
                        ("order", "1"),
                        ("web_location", WEB_LOCATION),
                    ],
                )?;
                let more = page < data.page_count.unwrap_or_default();
                Ok(ContentPage::numbered(
                    data.data
                        .unwrap_or_default()
                        .into_iter()
                        .map(AudioEntry::into_item)
                        .collect(),
                    page,
                    more,
                ))
            }
            ContentKind::RecentCoins | ContentKind::RecentLikes => {
                let endpoint = if kind == ContentKind::RecentCoins {
                    "https://app.bilibili.com/x/v2/space/coinarc"
                } else {
                    "https://app.bilibili.com/x/v2/space/likearc"
                };
                let data: NativeList<VideoEntry> = self.get_app(
                    endpoint,
                    &[
                        ("vmid", &mid),
                        ("pn", &page.to_string()),
                        ("ps", &AV_PAGE_SIZE.to_string()),
                    ],
                )?;
                Ok(data.numbered(page, AV_PAGE_SIZE, video))
            }
            ContentKind::Favorites | ContentKind::FavoriteSubscriptions => {
                let endpoint = if kind == ContentKind::Favorites {
                    "/x/v3/fav/folder/created/list"
                } else {
                    "/x/v3/fav/folder/collected/list"
                };
                let data: FavoriteListing = self.get(
                    endpoint,
                    &[
                        ("up_mid", &mid),
                        ("pn", &page.to_string()),
                        ("ps", &AV_PAGE_SIZE.to_string()),
                        ("platform", "web"),
                    ],
                )?;
                let items = data.list.unwrap_or_default().into_iter().map(favorite).collect();
                Ok(ContentPage::numbered(items, page, data.has_more))
            }
            ContentKind::Courses => {
                let data: CoursePage = self.get(
                    "/pugv/app/web/season/page",
                    &[
                        ("mid", &mid),
                        ("pn", &page.to_string()),
                        ("ps", &COLLECTION_PAGE_SIZE.to_string()),
                        ("web_location", WEB_LOCATION),
                    ],
                )?;
                let more = data.page.is_some_and(|page| page.next);
                let items = data
                    .items
                    .unwrap_or_default()
                    .into_iter()
                    .map(CourseEntry::into_item)
                    .collect();
                Ok(ContentPage::numbered(items, page, more))
            }
        }
    }

    pub fn collection(
        &self,
        uid: NonZeroU64,
        id: CollectionId,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError> {
        let mid = uid.to_string();
        let page = cursor.map_or(1, |cursor| cursor.page);
        let pn = page.to_string();
        let ps = COLLECTION_PAGE_SIZE.to_string();
        let referer = LinkTarget::user_home(uid);
        match id {
            CollectionId::Season(id) => {
                let data = self.season_archives(uid, id, page, COLLECTION_PAGE_SIZE)?;
                Ok(data.into_page(page))
            }
            CollectionId::Series(id) => {
                let data: CollectionDetail = self.get_for(
                    "/x/series/archives",
                    referer.as_str(),
                    &[
                        ("mid", &mid),
                        ("series_id", &id.to_string()),
                        ("pn", &pn),
                        ("ps", &ps),
                        ("sort", "desc"),
                        ("web_location", WEB_LOCATION),
                    ],
                )?;
                Ok(data.into_page(page))
            }
            CollectionId::Article(id) => {
                let data: ArticleDetail = self.get(
                    "/x/article/list/web/articles",
                    &[("id", &id.to_string()), ("web_location", "333.1400")],
                )?;
                Ok(ContentPage::done(
                    data.articles
                        .unwrap_or_default()
                        .into_iter()
                        .map(ArticleEntry::into_item)
                        .collect(),
                ))
            }
            CollectionId::Favorite(id) => {
                let data = self.api.favorite_page(
                    FavoriteScope::Folder(id),
                    "",
                    FavoriteOrder::Added,
                    page,
                    self.cookie.as_ref(),
                )?;
                Ok(content_from_favorites(data, page))
            }
            CollectionId::SubscribedSeason(id) => {
                let data = self.api.subscribed_season_page(id, page, self.cookie.as_ref())?;
                Ok(content_from_favorites(data, page))
            }
        }
    }

    fn season_archives(
        &self,
        owner: NonZeroU64,
        id: NonZeroU64,
        page: u64,
        limit: u64,
    ) -> Result<CollectionDetail, RequestError> {
        self.get_for(
            "/x/polymer/web-space/seasons_archives_list",
            LinkTarget::user_home(owner).as_str(),
            &[
                ("mid", &owner.to_string()),
                ("season_id", &id.to_string()),
                ("page_num", &page.to_string()),
                ("page_size", &limit.to_string()),
                ("sort_reverse", "false"),
                ("web_location", WEB_LOCATION),
            ],
        )
    }

    pub fn favorite_season(
        &self,
        owner: NonZeroU64,
        id: NonZeroU64,
        page: u64,
    ) -> Result<FavoritePage, RequestError> {
        let data = self.season_archives(owner, id, page, PAGE_SIZE)?;
        let items = data
            .archives
            .unwrap_or_default()
            .into_iter()
            .map(|archive| {
                let item = video(archive);
                let metadata = item.video_metadata.as_ref();
                let target = match item.target {
                    ItemTarget::Link(target) => Some(target),
                    _ => None,
                };
                FavoriteResource {
                    id: None,
                    owner_id: None,
                    title: item.title,
                    subtitle: item.description,
                    cover: item.image,
                    target,
                    duration: metadata.and_then(|metadata| metadata.duration),
                    added_at: None,
                    views: metadata.and_then(|metadata| metadata.views),
                }
            })
            .collect();
        Ok(FavoritePage {
            complete: false,
            total: Some(data.page.count),
            items,
            info: None,
            has_more: data.page.more(page, PAGE_SIZE),
        })
    }

    fn native_archive(
        &self,
        uid: &str,
        kind: ContentKind,
        page: u64,
        offset: &str,
    ) -> Result<ContentPage, RequestError> {
        let endpoint = match kind {
            ContentKind::Videos => "https://app.bilibili.com/x/v2/space/archive/cursor",
            ContentKind::ChargingVideos => "https://app.bilibili.com/x/v2/space/archive/charging",
            ContentKind::Bangumi => "https://app.bilibili.com/x/v2/space/bangumi",
            ContentKind::Comics => "https://app.bilibili.com/x/v2/space/comic",
            _ => unreachable!(),
        };
        let size = AV_PAGE_SIZE.to_string();
        let pn = page.to_string();
        let mut query = Vec::from(APP_PARAMS);
        query.extend([("vmid", uid), ("ps", size.as_str()), ("pn", pn.as_str())]);
        if kind == ContentKind::Videos {
            query.extend([("qn", "80"), ("order", "pubdate"), ("include_cursor", "false")]);
            if !offset.is_empty() {
                query.push(("aid", offset));
            }
        } else {
            query.push(("qn", "32"));
        }

        let data: NativeList<VideoEntry> = self.get_app(endpoint, &query)?;
        match kind {
            ContentKind::Videos => {
                let next_offset = data
                    .next_cursor
                    .or_else(|| data.item.as_ref()?.last()?.video_id().map(|id| id.to_string()))
                    .filter(|next| !next.is_empty() && next != offset);
                let next = if data.has_next == Some(true) {
                    next_offset.map(|offset| Cursor::next(page, Some(offset)))
                } else {
                    None
                };
                let items = data.item.unwrap_or_default().into_iter().map(video).collect();
                Ok(ContentPage { items, next })
            }
            ContentKind::Bangumi => Ok(data.numbered(page, AV_PAGE_SIZE, season)),
            ContentKind::Comics => Ok(data.numbered(page, AV_PAGE_SIZE, entries::comic)),
            _ => Ok(data.numbered(page, AV_PAGE_SIZE, video)),
        }
    }

    pub(super) fn dynamics(
        &self,
        uid: NonZeroU64,
        keyword: &str,
        page: u64,
        offset: &str,
        filter: app_core::dynamics::Source,
    ) -> Result<app_core::dynamics::FeedPage, RequestError> {
        let parse = |data: serde_json::Value, current: &str| {
            if !data["items"].is_array() && data["load_next"] != true {
                return Err(RequestError::InvalidResponse("动态列表缺少内容。".into()));
            }
            let mut result =
                crate::bilibili::dynamics::read::response::feed_page(&data, Some(current), filter);
            if data["load_next"] == true {
                result.next = data["offset"].as_str().filter(|s| *s != current).map(str::to_owned);
            }
            result.next = result.next.filter(|s| !matches!(s.as_str(), "" | "-1"));
            Ok(result)
        };
        let referer = format!("{}/dynamic", LinkTarget::user_home(uid));
        if !keyword.is_empty() {
            let data: serde_json::Value = self.get_for(
                "/x/polymer/web-dynamic/v1/feed/space/search",
                &referer,
                &[
                    ("host_mid", &uid.to_string()),
                    ("page", &page.to_string()),
                    ("offset", offset),
                    ("keyword", keyword),
                    ("features", DYNAMIC_FEATURES),
                    ("web_location", WEB_LOCATION),
                ],
            )?;
            return parse(data, offset);
        }

        let data: serde_json::Value = self.get_wbi(
            "/x/polymer/web-dynamic/v1/feed/space",
            &referer,
            [
                ("host_mid", uid.to_string()),
                ("offset", offset.to_owned()),
                ("timezone_offset", "-480".into()),
                ("features", DYNAMIC_FEATURES.into()),
                ("platform", "web".into()),
                ("web_location", WEB_LOCATION.into()),
                ("dm_img_list", "[]".into()),
                ("dm_img_inter", r#"{"ds":[],"wh":[0,0,0],"of":[0,0,0]}"#.into()),
                (
                    "x-bili-device-req-json",
                    r#"{"platform":"web","device":"pc","spmid":"333.1387"}"#.into(),
                ),
            ],
        )?;
        parse(data, offset)
    }

    fn opus(&self, uid: &str, page: u64, offset: &str) -> Result<ContentPage, RequestError> {
        let data: OffsetPage<OpusEntry> = self.get_wbi(
            "/x/polymer/web-dynamic/v1/opus/feed/space",
            super::SPACE,
            [
                ("host_mid", uid.into()),
                ("page", page.to_string()),
                ("offset", offset.into()),
                ("type", "all".into()),
                ("web_location", WEB_LOCATION.into()),
            ],
        )?;
        Ok(data.into_page(page, offset, OpusEntry::into_item))
    }

    fn collections(&self, uid: &str, page: u64) -> Result<ContentPage, RequestError> {
        let data: CollectionsResponse = self.get(
            "/x/polymer/web-space/seasons_series_list",
            &[
                ("mid", uid),
                ("page_num", &page.to_string()),
                ("page_size", &COLUMN_PAGE_SIZE.to_string()),
            ],
        )?;
        let data = data.items_lists;
        let more = data.page.more(page, COLUMN_PAGE_SIZE);
        let items = data
            .seasons_list
            .unwrap_or_default()
            .into_iter()
            .chain(data.series_list.unwrap_or_default())
            .filter_map(|entry| entry.meta.into_item())
            .collect();
        Ok(ContentPage::numbered(items, page, more))
    }

    fn article_collections(&self, uid: &str) -> Result<ContentPage, RequestError> {
        let mut query = Vec::from(APP_PARAMS);
        let size = COLUMN_PAGE_SIZE.to_string();
        query.extend([("vmid", uid), ("pn", "1"), ("ps", &size)]);
        let data: ArticleCollectionPage =
            self.get_app("https://app.bilibili.com/x/v2/space/article", &query)?;
        Ok(ContentPage::done(
            data.lists
                .unwrap_or_default()
                .into_iter()
                .filter_map(article_collection)
                .collect(),
        ))
    }
}

#[derive(Deserialize)]
struct NativeList<T> {
    item: Option<Vec<T>>,
    count: Option<u64>,
    has_next: Option<bool>,
    next_cursor: Option<String>,
}

impl<T> NativeList<T> {
    fn numbered(self, page: u64, limit: u64, item: impl Fn(T) -> ContentItem) -> ContentPage {
        let items = self.item.unwrap_or_default();
        let more = !items.is_empty()
            && self
                .has_next
                .unwrap_or_else(|| self.count.is_some_and(|total| page.saturating_mul(limit) < total));
        ContentPage::numbered(items.into_iter().map(item).collect(), page, more)
    }
}

#[derive(Deserialize)]
struct OffsetPage<T> {
    items: Option<Vec<T>>,
    offset: Option<String>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    load_next: bool,
}

impl<T> OffsetPage<T> {
    fn next_offset(&self, current: &str) -> Option<&str> {
        self.offset
            .as_deref()
            .filter(|offset| !matches!(*offset, "" | "-1") && *offset != current)
    }

    fn into_page(self, page: u64, current: &str, item: impl Fn(T) -> ContentItem) -> ContentPage {
        let next = (self.has_more || self.load_next)
            .then(|| self.next_offset(current))
            .flatten()
            .map(|offset| Cursor::next(page, Some(offset.to_owned())));
        let items = self.items.unwrap_or_default().into_iter().map(item).collect();
        ContentPage { items, next }
    }
}

#[derive(Deserialize)]
struct PageCount {
    #[serde(alias = "total")]
    count: u64,
}

impl PageCount {
    fn more(&self, page: u64, limit: u64) -> bool {
        page.saturating_mul(limit) < self.count
    }
}

#[derive(Deserialize)]
struct AudioPage {
    data: Option<Vec<AudioEntry>>,
    #[serde(rename = "pageCount")]
    page_count: Option<u64>,
}

#[derive(Deserialize)]
struct FavoriteListing {
    list: Option<Vec<FavoriteEntry>>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
struct CoursePage {
    items: Option<Vec<CourseEntry>>,
    page: Option<CoursePagination>,
}

#[derive(Deserialize)]
struct CoursePagination {
    #[serde(default)]
    next: bool,
}

#[derive(Deserialize)]
struct CollectionsResponse {
    items_lists: CollectionsPage,
}

#[derive(Deserialize)]
struct CollectionsPage {
    page: PageCount,
    seasons_list: Option<Vec<CollectionEntry>>,
    series_list: Option<Vec<CollectionEntry>>,
}

#[derive(Deserialize)]
struct CollectionEntry {
    meta: entries::VideoCollectionEntry,
}

#[derive(Deserialize)]
struct CollectionDetail {
    archives: Option<Vec<VideoEntry>>,
    page: PageCount,
}

impl CollectionDetail {
    fn into_page(self, page: u64) -> ContentPage {
        let items = self.archives.unwrap_or_default().into_iter().map(video).collect();
        ContentPage::numbered(items, page, self.page.more(page, COLLECTION_PAGE_SIZE))
    }
}

#[derive(Deserialize)]
struct ArticleCollectionPage {
    lists: Option<Vec<ArticleCollectionEntry>>,
}

#[derive(Deserialize)]
struct ArticleDetail {
    articles: Option<Vec<ArticleEntry>>,
}

fn content_from_favorites(data: FavoritePage, page: u64) -> ContentPage {
    let data = data.page(page);
    ContentPage::numbered(
        data.items
            .into_iter()
            .map(|item| ContentItem {
                title: item.title,
                description: item.subtitle,
                image: item.cover,
                target: item.target.map_or(ItemTarget::None, ItemTarget::Link),
                video_metadata: None,

                article_id: None,
            })
            .collect(),
        page,
        data.has_more,
    )
}
