use std::{num::NonZeroU64, time::Duration};

use chrono::DateTime;
use serde::Deserialize;
use serde_json::Value;

use crate::bilibili::{Origin, dynamics::read::response::number};

use super::{CollectionId, ContentItem, ItemTarget, LinkTarget, VideoMetadata};

pub(super) fn image(value: Option<String>) -> Option<String> {
    crate::bilibili::image_url(value.as_deref()?).map(Into::into)
}

fn item(
    title: Option<String>,
    description: Option<String>,
    cover: Option<String>,
    target: ItemTarget,
) -> ContentItem {
    ContentItem {
        article_id: None,
        title: title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "未命名内容".into()),
        description: description.unwrap_or_default(),
        image: image(cover),
        target,
        video_metadata: None,
    }
}

fn web_page(origin: Origin, path: &str, id: NonZeroU64) -> LinkTarget {
    LinkTarget::Page(origin.with_path(&format!("{path}{id}")))
}

fn target(link: Option<LinkTarget>) -> ItemTarget {
    link.map_or(ItemTarget::None, ItemTarget::Link)
}

fn count(value: Option<u64>, unit: &str) -> Option<String> {
    value.map(|count| format!("{count} {unit}"))
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Number {
    Integer(u64),
    Text(String),
}

impl Number {
    pub(super) fn get(&self) -> Option<NonZeroU64> {
        match self {
            Self::Integer(id) => NonZeroU64::new(*id),
            Self::Text(id) => id.parse().ok(),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct VideoEntry {
    #[serde(default)]
    owner: Value,
    #[serde(default)]
    author: Value,
    #[serde(default)]
    name: Value,
    title: Option<String>,
    description: Option<String>,
    desc: Option<String>,
    intro: Option<String>,
    subtitle: Option<String>,
    cover: Option<String>,
    pic: Option<String>,
    bvid: Option<String>,
    aid: Option<Number>,
    id: Option<Number>,
    param: Option<Number>,
    uri: Option<String>,
    link: Option<String>,
    newest_ep_index: Option<String>,
    #[serde(default)]
    duration: Value,
    #[serde(default)]
    play: Value,
    #[serde(default)]
    stat: Value,
    #[serde(default)]
    pubdate: Value,
    #[serde(default)]
    ctime: Value,
}

impl VideoEntry {
    pub(super) fn video_id(&self) -> Option<NonZeroU64> {
        self.aid
            .as_ref()
            .and_then(Number::get)
            .or_else(|| self.param.as_ref().and_then(Number::get))
            .or_else(|| self.id.as_ref().and_then(Number::get))
    }

    fn video_link(&self) -> Option<LinkTarget> {
        self.bvid
            .as_deref()
            .and_then(LinkTarget::parse)
            .or_else(|| self.uri.as_deref().or(self.link.as_deref()).and_then(LinkTarget::parse))
            .or_else(|| LinkTarget::parse(&format!("av{}", self.video_id()?)))
    }

    fn into_item(self, target: ItemTarget) -> ContentItem {
        item(
            self.title,
            self.description
                .or(self.desc)
                .or(self.intro)
                .or(self.subtitle)
                .or(self.newest_ep_index),
            self.cover.or(self.pic),
            target,
        )
    }
}

pub(super) fn video(entry: VideoEntry) -> ContentItem {
    let link = entry.video_link();
    let metadata = video_metadata(
        [&entry.owner["name"], &entry.author["name"], &entry.author, &entry.name]
            .into_iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .find(|name| !name.is_empty())
            .map(str::to_owned),
        number(&entry.duration),
        number(&entry.stat["view"]).or_else(|| number(&entry.play)),
        published_at(number(&entry.pubdate)).or_else(|| published_at(number(&entry.ctime))),
    );
    let mut item = entry.into_item(target(link));
    item.video_metadata = metadata;
    item
}

pub(super) fn published_at(seconds: Option<u64>) -> Option<chrono::DateTime<chrono::Utc>> {
    let seconds = i64::try_from(NonZeroU64::new(seconds?)?.get()).ok()?;
    DateTime::from_timestamp(seconds, 0)
}

pub(super) fn video_metadata(
    creator: Option<String>,
    seconds: Option<u64>,
    views: Option<u64>,
    published_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<VideoMetadata> {
    let duration = seconds
        .and_then(NonZeroU64::new)
        .map(|seconds| Duration::from_secs(seconds.get()));
    (creator.is_some() || duration.is_some() || views.is_some() || published_at.is_some())
        .then_some(VideoMetadata { creator, duration, views, published_at })
}

pub(super) fn season(entry: VideoEntry) -> ContentItem {
    let link = entry.video_id().map(|id| web_page(Origin::Web, "bangumi/play/ss", id));
    let mut item = entry.into_item(target(link));
    if let Ok(episodes) = item.description.trim().parse::<NonZeroU64>() {
        item.description = format!("共 {episodes} 集");
    }
    item
}

pub(super) fn comic(entry: VideoEntry) -> ContentItem {
    let link = entry.video_id().map(|id| web_page(Origin::Manga, "detail/mc", id));
    entry.into_item(target(link))
}

#[derive(Deserialize)]
pub(super) struct VideoCollectionEntry {
    season_id: Option<NonZeroU64>,
    series_id: Option<NonZeroU64>,
    name: Option<String>,
    title: Option<String>,
    cover: Option<String>,
    description: Option<String>,
    total: Option<u64>,
    count: Option<u64>,
}

impl VideoCollectionEntry {
    pub(super) fn into_item(self) -> Option<ContentItem> {
        let id = self
            .season_id
            .map(CollectionId::Season)
            .or_else(|| self.series_id.map(CollectionId::Series))?;
        Some(item(
            self.title.or(self.name),
            self.description
                .filter(|text| !text.is_empty())
                .or_else(|| count(self.total.or(self.count), "个视频")),
            self.cover,
            ItemTarget::Collection(id),
        ))
    }
}

#[derive(Deserialize)]
pub(super) struct FavoriteEntry {
    id: Option<u64>,
    media_id: Option<u64>,
    title: Option<String>,
    cover: Option<String>,
    intro: Option<String>,
    media_count: Option<u64>,
    count: Option<u64>,
    state: Option<u8>,
    #[serde(rename = "type")]
    kind: Option<u8>,
}

pub(super) fn favorite(entry: FavoriteEntry) -> ContentItem {
    let id = match entry.kind {
        Some(21) => entry.id.and_then(NonZeroU64::new).map(CollectionId::SubscribedSeason),
        _ => entry
            .media_id
            .and_then(NonZeroU64::new)
            .or_else(|| entry.id.and_then(NonZeroU64::new))
            .map(CollectionId::Favorite),
    };
    let target = match (entry.state, id) {
        (Some(1), _) | (_, None) => ItemTarget::None,
        (_, Some(id)) => ItemTarget::Collection(id),
    };
    item(
        entry.title,
        entry
            .intro
            .filter(|text| !text.is_empty())
            .or_else(|| count(entry.media_count.or(entry.count), "个视频")),
        entry.cover,
        target,
    )
}

#[derive(Deserialize)]
pub(super) struct ArticleCollectionEntry {
    id: Option<NonZeroU64>,
    name: Option<String>,
    image_url: Option<String>,
    summary: Option<String>,
    articles_count: Option<u64>,
}

pub(super) fn article_collection(entry: ArticleCollectionEntry) -> Option<ContentItem> {
    Some(item(
        entry.name,
        entry
            .summary
            .filter(|text| !text.is_empty())
            .or_else(|| count(entry.articles_count, "篇专栏")),
        entry.image_url,
        ItemTarget::Collection(CollectionId::Article(entry.id?)),
    ))
}

#[derive(Deserialize)]
pub(super) struct ArticleEntry {
    id: Option<NonZeroU64>,
    title: Option<String>,
    summary: Option<String>,
    dyn_id_str: Option<Number>,
    uri: Option<String>,
    image_urls: Option<Vec<String>>,
    origin_image_urls: Option<Vec<String>>,
}

impl ArticleEntry {
    pub(super) fn into_item(self) -> ContentItem {
        let link = self
            .uri
            .as_deref()
            .and_then(LinkTarget::parse)
            .or_else(|| {
                self.dyn_id_str
                    .as_ref()
                    .and_then(Number::get)
                    .map(|id| web_page(Origin::Web, "opus/", id))
            })
            .or_else(|| self.id.map(|id| web_page(Origin::Web, "read/cv", id)));
        let mut item = item(
            self.title,
            self.summary,
            self.origin_image_urls
                .or(self.image_urls)
                .and_then(|images| images.into_iter().next()),
            target(link),
        );
        item.article_id = self.id;
        item
    }
}

#[derive(Deserialize)]
pub(super) struct AudioEntry {
    id: Option<NonZeroU64>,
    title: Option<String>,
    intro: Option<String>,
    author: Option<String>,
    cover: Option<String>,
}

impl AudioEntry {
    pub(super) fn into_item(self) -> ContentItem {
        let link = self.id.map(|id| web_page(Origin::Web, "audio/au", id));
        item(
            self.title,
            self.intro.filter(|text| !text.is_empty()).or(self.author),
            self.cover,
            target(link),
        )
    }
}

#[derive(Deserialize)]
pub(super) struct CourseEntry {
    season_id: Option<NonZeroU64>,
    param: Option<Number>,
    title: Option<String>,
    subtitle: Option<String>,
    status: Option<String>,
    cover: Option<String>,
}

impl CourseEntry {
    pub(super) fn into_item(self) -> ContentItem {
        let link = self
            .season_id
            .or_else(|| self.param.as_ref().and_then(Number::get))
            .map(|id| web_page(Origin::Web, "cheese/play/ss", id));
        item(self.title, self.subtitle.or(self.status), self.cover, target(link))
    }
}

#[derive(Deserialize)]
pub(super) struct OpusEntry {
    opus_id: Option<Number>,
    #[serde(default)]
    pub_ts: Value,
    #[serde(default)]
    stat: Value,
    jump_url: Option<String>,
    content: Option<String>,
    cover: Option<OpusImage>,
}

#[derive(Deserialize)]
struct OpusImage {
    url: Option<String>,
}

impl OpusEntry {
    pub(super) fn into_item(self) -> ContentItem {
        let link = self.jump_url.as_deref().and_then(LinkTarget::parse).or_else(|| {
            self.opus_id
                .as_ref()
                .and_then(Number::get)
                .map(|id| web_page(Origin::Web, "opus/", id))
        });
        let (title, description) = text_preview(self.content);
        let date = published_at(number(&self.pub_ts))
            .map(|date| date.with_timezone(&chrono::Local).format("%Y年%-m月%-d日").to_string());
        let likes = number(&self.stat["like"]).map(|likes| format!("{likes} 赞"));
        let details = [date, likes, description]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        item(
            Some(title.unwrap_or_else(|| "图文".into())),
            Some(details),
            self.cover.and_then(|cover| cover.url),
            target(link),
        )
    }
}

pub(super) fn post_item(entry: app_core::dynamics::FeedItem) -> Option<ContentItem> {
    let app_core::dynamics::FeedItem::Post(post) = entry else {
        return None;
    };
    let body = post.body.iter().map(|segment| segment.text()).collect::<String>();
    let (title, _) = text_preview(Some(if post.title.is_empty() { body } else { post.title }));
    let cover = post
        .pictures
        .first()
        .map(|picture| picture.url.to_string())
        .or(post.media.and_then(|media| media.cover));
    let stats = format!("{} 赞", post.stats.likes);
    let details = if post.published.is_empty() {
        stats
    } else {
        format!("{} · {stats}", post.published)
    };
    Some(item(
        title,
        Some(details),
        cover,
        target(Some(LinkTarget::Page(post.id.url()))),
    ))
}

fn text_preview(text: Option<String>) -> (Option<String>, Option<String>) {
    let Some(text) = text else {
        return (None, None);
    };
    let text = text.trim();
    if text.is_empty() {
        return (None, None);
    }
    let first_line = text.lines().next().unwrap_or_default();
    let mut title: String = first_line.chars().take(72).collect();
    if title.len() < first_line.len() {
        title.push('…');
    }
    let description = (title != text).then(|| text.to_owned());
    (Some(title), description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_counts_have_units_and_text_is_preserved() {
        for (value, expected) in [("12", "共 12 集"), ("更新至第 3 话", "更新至第 3 话"), ("OVA", "OVA")]
        {
            let entry = serde_json::from_value(serde_json::json!({"newest_ep_index": value})).unwrap();
            assert_eq!(season(entry).description, expected);
        }
    }

    #[test]
    fn creator_is_independent_of_video_description() {
        for data in [
            serde_json::json!({"owner": {"name": "作者"}, "desc": "简介"}),
            serde_json::json!({"author": "作者"}),
            serde_json::json!({"name": "作者"}),
        ] {
            let item = video(serde_json::from_value(data).unwrap());
            assert_eq!(item.video_metadata.unwrap().creator.as_deref(), Some("作者"));
        }
        let item = video(serde_json::from_value(serde_json::json!({"desc": "简介"})).unwrap());
        assert!(item.video_metadata.is_none());
    }

    #[test]
    fn favorite_count_has_a_video_unit() {
        let entry = serde_json::from_value(serde_json::json!({"media_count": 43})).unwrap();
        assert_eq!(favorite(entry).description, "43 个视频");
    }
}
