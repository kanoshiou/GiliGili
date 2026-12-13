use std::{num::NonZeroU64, time::Duration};

use chrono::DateTime;
use serde::Deserialize;
use serde_json::Value;

use crate::bilibili::{
    Origin,
    comments::Picture,
    dynamics::read::response::number,
    image_url,
    links::{Bvid, VideoId, VideoLink},
};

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
        dynamic_video: None,
        pictures: Vec::new(),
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
    seconds: Option<u64>,
    views: Option<u64>,
    published_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<VideoMetadata> {
    let duration = seconds
        .and_then(NonZeroU64::new)
        .map(|seconds| Duration::from_secs(seconds.get()));
    (duration.is_some() || views.is_some() || published_at.is_some()).then_some(VideoMetadata {
        duration,
        views,
        published_at,
    })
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
        item(
            Some(title.unwrap_or_else(|| "图文".into())),
            description,
            self.cover.and_then(|cover| cover.url),
            target(link),
        )
    }
}

#[derive(Deserialize)]
pub(super) struct DynamicEntry {
    id_str: Option<Number>,
    modules: Option<DynamicModules>,
    orig: Option<Box<DynamicEntry>>,
}

#[derive(Deserialize)]
struct DynamicModules {
    module_author: Option<DynamicAuthor>,
    module_dynamic: Option<DynamicBody>,
}

#[derive(Deserialize)]
struct DynamicAuthor {
    pub_time: Option<String>,
}

#[derive(Deserialize)]
struct DynamicBody {
    desc: Option<DynamicText>,
    major: Option<DynamicMajor>,
}

#[derive(Deserialize)]
struct DynamicText {
    text: Option<String>,
}

#[derive(Deserialize)]
struct DynamicMajor {
    archive: Option<DynamicCard>,
    ugc_season: Option<DynamicCard>,
    article: Option<DynamicCard>,
    pgc: Option<DynamicCard>,
    music: Option<DynamicCard>,
    live: Option<DynamicCard>,
    common: Option<DynamicCard>,
    opus: Option<DynamicOpus>,
    draw: Option<DynamicDraw>,
}

#[derive(Deserialize)]
struct DynamicCard {
    aid: Option<Number>,
    bvid: Option<String>,
    jump_url: Option<String>,
    title: Option<String>,
    desc: Option<String>,
    cover: Option<String>,
    covers: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct DynamicOpus {
    title: Option<String>,
    summary: Option<DynamicText>,
    pics: Option<Vec<DynamicPicture>>,
}

#[derive(Deserialize)]
struct DynamicDraw {
    items: Option<Vec<DynamicPicture>>,
}

#[derive(Deserialize)]
struct DynamicPicture {
    url: Option<String>,
    src: Option<String>,
    live_url: Option<String>,
    live_video_url: Option<String>,
    width: Option<Number>,
    height: Option<Number>,
}

impl DynamicEntry {
    pub(super) fn into_item(self) -> ContentItem {
        let link = self
            .id_str
            .as_ref()
            .and_then(Number::get)
            .map(|id| web_page(Origin::Web, "opus/", id));
        let original = self.orig.map(|original| original.into_item());
        let (published, body) = self.modules.map_or((None, None), |modules| {
            (
                modules.module_author.and_then(|author| author.pub_time),
                modules.module_dynamic,
            )
        });
        let (desc, major) =
            body.map_or((None, None), |body| (body.desc.and_then(|desc| desc.text), body.major));
        let video = major
            .as_ref()
            .and_then(|major| major.archive.as_ref().or(major.ugc_season.as_ref()))
            .and_then(DynamicCard::video);
        let photos = major.as_ref().map_or_else(Vec::new, DynamicMajor::pictures);
        let (title, detail, cover) = major.map_or((None, None, None), DynamicMajor::fields);
        let (title, description) = if title.as_deref().is_some_and(|title| !title.is_empty()) {
            (title, desc.or(detail))
        } else {
            text_preview(desc.or(detail))
        };
        let description = [published, description]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let (original_title, original_cover, original_video, original_photos) = original
            .map_or((None, None, None, Vec::new()), |item| {
                (Some(item.title), item.image, item.dynamic_video, item.pictures)
            });
        let mut entry = item(
            title.or(original_title).or_else(|| Some("动态".into())),
            Some(description),
            cover.or(original_cover),
            target(link),
        );
        entry.dynamic_video = video.or(original_video);
        entry.pictures = if photos.is_empty() {
            original_photos
        } else {
            photos
        };
        entry
    }
}

impl DynamicCard {
    fn video(&self) -> Option<VideoId> {
        self.bvid
            .as_deref()
            .and_then(Bvid::parse)
            .map(VideoId::Bv)
            .or_else(|| self.aid.as_ref().and_then(Number::get).map(VideoId::Av))
            .or_else(|| self.jump_url.as_deref().and_then(VideoLink::parse).map(|link| link.id))
    }
}

impl DynamicMajor {
    fn pictures(&self) -> Vec<Picture> {
        self.opus
            .as_ref()
            .and_then(|opus| opus.pics.as_ref())
            .or_else(|| self.draw.as_ref()?.items.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|picture| {
                Some(Picture {
                    url: image_url(picture.url.as_deref().or(picture.src.as_deref())?)?.into(),
                    motion: picture
                        .live_url
                        .as_deref()
                        .or(picture.live_video_url.as_deref())
                        .and_then(image_url),
                    width: picture
                        .width
                        .as_ref()
                        .and_then(Number::get)
                        .and_then(|width| width.get().try_into().ok())
                        .unwrap_or_default(),
                    height: picture
                        .height
                        .as_ref()
                        .and_then(Number::get)
                        .and_then(|height| height.get().try_into().ok())
                        .unwrap_or_default(),
                })
            })
            .collect()
    }

    fn fields(self) -> (Option<String>, Option<String>, Option<String>) {
        if let Some(card) = self
            .archive
            .or(self.ugc_season)
            .or(self.article)
            .or(self.pgc)
            .or(self.music)
            .or(self.live)
            .or(self.common)
        {
            return (card.title, card.desc, card.cover.or_else(|| card.covers?.into_iter().next()));
        }
        if let Some(opus) = self.opus {
            return (
                opus.title,
                opus.summary.and_then(|summary| summary.text),
                first_picture(opus.pics),
            );
        }
        (None, None, first_picture(self.draw.and_then(|draw| draw.items)))
    }
}

fn first_picture(pictures: Option<Vec<DynamicPicture>>) -> Option<String> {
    pictures?.into_iter().find_map(|picture| picture.url.or(picture.src))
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
    fn favorite_count_has_a_video_unit() {
        let entry = serde_json::from_value(serde_json::json!({"media_count": 43})).unwrap();
        assert_eq!(favorite(entry).description, "43 个视频");
    }
}
