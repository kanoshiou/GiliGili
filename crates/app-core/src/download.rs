use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    num::{NonZeroU32, NonZeroU64},
};

use http::HeaderValue;
use media_core::source::TrackVolume;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    RequestError, VideoDetail, VideoPart,
    links::{Bvid, VideoLink},
    offline::MediaTransport,
};

mod picker;

pub use picker::Picker;

#[derive(Clone)]
pub enum Source {
    Video(VideoLink),
    Episode(NonZeroU64),
    Season(NonZeroU64),
    Media(NonZeroU64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EpisodeIndex(usize);

impl EpisodeIndex {
    pub fn get(self) -> usize {
        self.0
    }
}

pub struct CatalogGroup {
    pub title: String,
    pub episodes: Vec<EpisodeIndex>,
}

pub struct Catalog {
    pub selected: EpisodeIndex,
    pub parts: Vec<EpisodeIndex>,
    pub groups: Vec<CatalogGroup>,
    episodes: Vec<Episode>,
}

impl Catalog {
    pub fn new(
        parts: Vec<Episode>,
        groups: Vec<(String, Vec<Episode>)>,
        selected: (&Bvid, NonZeroU64),
    ) -> Option<Self> {
        let mut episodes: Vec<Episode> = Vec::new();
        let mut indices = HashMap::new();
        let mut scope = |members: Vec<Episode>| {
            let mut seen = HashSet::new();
            members
                .into_iter()
                .map(|episode| match indices.entry((episode.bvid.clone(), episode.cid)) {
                    Entry::Vacant(entry) => {
                        let index = EpisodeIndex(episodes.len());
                        episodes.push(episode);
                        entry.insert(index);
                        index
                    }
                    Entry::Occupied(entry) => {
                        let index = *entry.get();
                        let canonical = &mut episodes[index.get()];
                        if canonical.group.is_none() {
                            canonical.group = episode.group;
                        }
                        index
                    }
                })
                .filter(|index| seen.insert(*index))
                .collect::<Vec<_>>()
        };
        let parts = scope(parts);
        let groups = groups
            .into_iter()
            .filter_map(|(title, members)| {
                let episodes = scope(members);
                (!episodes.is_empty()).then_some(CatalogGroup { title, episodes })
            })
            .collect();
        let selected = *indices.get(&(selected.0.clone(), selected.1))?;
        Some(Self { selected, parts, groups, episodes })
    }

    pub fn episode(&self, index: EpisodeIndex) -> Option<&Episode> {
        self.episodes.get(index.get())
    }

    pub fn entries(&self) -> impl Iterator<Item = (EpisodeIndex, &Episode)> + '_ {
        self.episodes
            .iter()
            .enumerate()
            .map(|(index, episode)| (EpisodeIndex(index), episode))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Episode {
    pub bvid: Bvid,
    pub aid: Option<NonZeroU64>,
    pub cid: NonZeroU64,
    pub part: NonZeroU32,
    pub episode_id: Option<NonZeroU64>,
    pub video_title: String,
    pub title: String,
    pub cover: Option<String>,
    pub duration_ms: u64,
    pub group: Option<Group>,
}

impl Episode {
    pub fn local_detail(&self) -> VideoDetail {
        VideoDetail {
            bvid: self.bvid.clone(),
            aid: self.aid,
            title: if self.title.is_empty() {
                self.video_title.clone()
            } else {
                self.title.clone()
            },
            owner: String::new(),
            owner_id: None,
            owner_avatar: None,
            published_at: None,
            stats: None,
            staff: Vec::new(),
            warning: None,
            description: String::new(),
            cover: self.cover.clone(),
            collection: None,
            interactive: false,
            redirected_episode: None,
            parts: vec![VideoPart {
                number: self.part,
                cid: self.cid,
                title: self.title.clone(),
                duration: (self.duration_ms > 0)
                    .then(|| std::time::Duration::from_millis(self.duration_ms)),
            }],
            playback: Ok(()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub kind: GroupKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_kind: Option<crate::pgc::SeasonKind>,
    pub id: NonZeroU64,
    pub title: String,
    pub order: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GroupKind {
    Collection,
    Bangumi,
}

pub struct Track {
    pub urls: Vec<String>,
    pub size: Option<u64>,
    pub duration_ms: u64,
    pub identity: String,
}

pub struct Quality {
    pub id: u32,
    pub label: String,
    pub tracks: Vec<Track>,
}

pub struct Streams {
    pub video: Vec<Quality>,
    pub audio: Vec<Quality>,
    pub referer: String,
    pub duration_ms: u64,
    pub volume: Option<TrackVolume>,
    pub clips: Vec<Marker>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Marker {
    pub start: f64,
    pub end: f64,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Subtitle {
    pub label: String,
    pub vtt: String,
    #[serde(default)]
    pub automatic: bool,
}

pub struct PlayInfo {
    pub subtitles: Vec<Subtitle>,
    pub chapters: Vec<Marker>,
}

pub trait Downloads {
    fn download_catalog(
        &self,
        source: &Source,
        cookie: Option<&HeaderValue>,
    ) -> Result<Catalog, RequestError>;

    fn download_streams(
        &self,
        episode: &Episode,
        quality: u32,
        cookie: Option<&HeaderValue>,
    ) -> Result<Streams, RequestError>;
}

pub trait OfflineDownloads: Downloads + crate::Assets {
    fn download_danmaku(
        &self,
        episode: &Episode,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<u8>, RequestError>;

    fn download_play_info(
        &self,
        episode: &Episode,
        cookie: Option<&HeaderValue>,
    ) -> Result<PlayInfo, RequestError>;

    fn download_sponsor(&self, server: &Url, episode: &Episode) -> Result<Vec<Marker>, RequestError>;

    fn download_group(
        &self,
        episode: &Episode,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<Group>, RequestError>;

    fn media_transport(&self) -> Box<dyn MediaTransport>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_shares_episodes_without_losing_scope_order_or_group_metadata() {
        let bvid = Bvid::parse("BV1B7411m7LV").unwrap();
        let second_bvid = Bvid::parse("BV1Q541167Qg").unwrap();
        let first = Episode {
            bvid: bvid.clone(),
            aid: None,
            cid: NonZeroU64::MIN,
            part: NonZeroU32::MIN,
            episode_id: None,
            video_title: "当前视频".into(),
            title: "当前分 P".into(),
            cover: None,
            duration_ms: 1000,
            group: None,
        };
        let second = Episode {
            cid: NonZeroU64::new(2).unwrap(),
            part: NonZeroU32::new(2).unwrap(),
            ..first.clone()
        };
        let other_video = Episode { bvid: second_bvid, ..first.clone() };
        let collection_copy = Episode {
            title: "旧标题".into(),
            group: Some(Group {
                kind: GroupKind::Collection,
                season_kind: None,
                id: NonZeroU64::MIN,
                title: "合集".into(),
                order: 3,
            }),
            ..first.clone()
        };
        let catalog = Catalog::new(
            vec![first.clone(), first, second],
            vec![
                ("空分区".into(), vec![]),
                (
                    "正片".into(),
                    vec![other_video, collection_copy.clone(), collection_copy.clone()],
                ),
                ("花絮".into(), vec![collection_copy]),
            ],
            (&bvid, NonZeroU64::MIN),
        )
        .unwrap();

        assert_eq!(catalog.parts.len(), 2);
        assert_eq!(catalog.groups.len(), 2);
        assert_eq!(catalog.selected, catalog.parts[0]);
        let entries: Vec<_> = catalog.entries().collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(catalog.groups[0].title, "正片");
        assert_eq!(catalog.groups[0].episodes, [entries[2].0, catalog.selected]);
        assert_eq!(catalog.groups[1].episodes, [catalog.selected]);
        let selected = catalog.episode(catalog.selected).unwrap();
        assert_eq!(selected.title, "当前分 P");
        assert_eq!(selected.group.as_ref().unwrap().order, 3);
    }
}
