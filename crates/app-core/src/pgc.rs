use std::num::{NonZeroU32, NonZeroU64};

use http::HeaderValue;
use url::Url;

use crate::{
    RequestError, SITE, VideoDetail, VideoPart,
    links::{Bvid, VideoId, VideoLink, is_main_host, number, page_path, web_page},
    streams::PlaybackRestriction,
    video::{Relation, TripleOutcome, VideoAccount},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SeasonLink {
    Season(NonZeroU64),
    Episode(NonZeroU64),
    Media(NonZeroU64),
    Course(NonZeroU64),
    Lesson(NonZeroU64),
}

impl SeasonLink {
    pub fn from_short_url(url: &Url) -> Option<Self> {
        let ("b23.tv", path) = web_page(url)? else {
            return None;
        };
        let (prefix, digits) = path.strip_suffix('/').unwrap_or(path).split_at_checked(2)?;
        let id = number(digits)?;
        match prefix {
            "ss" => Some(Self::Season(id)),
            "ep" => Some(Self::Episode(id)),
            _ => None,
        }
    }

    pub fn from_url(url: &Url) -> Option<Self> {
        let (host, path) = web_page(url)?;
        if !is_main_host(host) {
            return None;
        }
        let path = page_path(path.trim_matches('/'));
        let (kind, id) = path.rsplit_once('/')?;
        let (prefix, digits) = id.split_at_checked(2)?;
        let id = number(digits)?;
        match (kind, prefix) {
            ("bangumi/play", "ss") => Some(Self::Season(id)),
            ("bangumi/play", "ep") => Some(Self::Episode(id)),
            ("bangumi/media", "md") => Some(Self::Media(id)),
            ("cheese/play", "ss") => Some(Self::Course(id)),
            ("cheese/play", "ep") => Some(Self::Lesson(id)),
            _ => None,
        }
    }

    pub fn address(self) -> String {
        let (path, id) = match self {
            Self::Season(id) => ("bangumi/play/ss", id),
            Self::Episode(id) => ("bangumi/play/ep", id),
            Self::Media(id) => ("bangumi/media/md", id),
            Self::Course(id) => ("cheese/play/ss", id),
            Self::Lesson(id) => ("cheese/play/ep", id),
        };
        format!("{SITE}{path}{id}")
    }

    pub fn is_course(self) -> bool {
        matches!(self, Self::Course(_) | Self::Lesson(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackEpisode {
    Bangumi(NonZeroU64),
    Course { id: NonZeroU64, aid: NonZeroU64 },
}

impl PlaybackEpisode {
    fn link(self) -> SeasonLink {
        match self {
            Self::Bangumi(id) => SeasonLink::Episode(id),
            Self::Course { id, .. } => SeasonLink::Lesson(id),
        }
    }

    pub fn referer(self) -> String {
        self.link().address()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SeasonKind {
    Anime,
    Film,
    Course,
}

pub struct Season {
    pub id: NonZeroU64,
    pub kind: SeasonKind,
    pub media_id: Option<NonZeroU64>,
    pub title: String,
    pub subtitle: Option<String>,
    pub description: String,
    pub cover: Option<String>,
    pub areas: Vec<String>,
    pub styles: Vec<String>,
    pub rating: Option<Rating>,
    pub stats: SeasonStats,
    pub update: Option<String>,
    pub published: Option<String>,
    pub seasons: Vec<SeasonChoice>,
    pub sections: Vec<EpisodeSection>,
    pub selected: Option<(usize, usize)>,
    pub resume: Option<SeasonResume>,
    pub owner: Option<SeasonOwner>,
}

#[derive(Clone, Copy)]
pub struct SeasonResume {
    pub episode: NonZeroU64,
    pub elapsed: Option<std::time::Duration>,
}

pub struct SeasonOwner {
    pub name: Option<String>,
    pub id: Option<NonZeroU64>,
}

pub struct SeasonChoice {
    pub id: NonZeroU64,
    pub title: String,
}

#[derive(Debug, PartialEq)]
pub struct RelatedSeason {
    pub season_id: NonZeroU64,
    pub title: String,
    pub cover: Option<String>,
    pub rating_score: Option<f32>,
    pub badge: Option<String>,
    pub subtitle: Option<String>,
    pub stat: Option<RelatedSeasonStat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelatedSeasonStat {
    Views(u64),
    Followers(u64),
}

#[derive(Clone, Copy)]
pub struct Rating {
    pub score: f32,
    pub count: Option<u64>,
}

#[derive(Default)]
pub struct SeasonStats {
    pub views: Option<u64>,
    pub danmakus: Option<u64>,
    pub follow_text: Option<String>,
}

pub struct EpisodeSection {
    pub title: String,
    pub episodes: Vec<SeasonEpisode>,
}

pub struct SeasonEpisode {
    pub id: NonZeroU64,
    pub title: String,
    pub cover: Option<String>,
    pub badge: Option<String>,
    pub restriction: Option<PlaybackRestriction>,
    pub preview: Option<String>,
    pub aid: Option<NonZeroU64>,
    pub bvid: Option<Bvid>,
    pub cid: Option<NonZeroU64>,
    pub duration_ms: u64,
}

impl SeasonEpisode {
    pub fn video_link(&self) -> Option<VideoLink> {
        Some(VideoLink {
            id: VideoId::Bv(self.bvid.clone()?),
            part: Some(NonZeroU32::MIN),
            start: None,
        })
    }

    pub fn playback(&self, kind: SeasonKind) -> Option<PlaybackEpisode> {
        match kind {
            SeasonKind::Course => Some(PlaybackEpisode::Course { id: self.id, aid: self.aid? }),
            _ => Some(PlaybackEpisode::Bangumi(self.id)),
        }
    }

    pub fn detail(&self, season: &Season) -> Option<VideoDetail> {
        let owner = season.owner.as_ref();
        Some(VideoDetail {
            bvid: self.bvid.clone()?,
            aid: self.aid,
            title: self.title.clone(),
            owner: owner.and_then(|owner| owner.name.clone()).unwrap_or_default(),
            owner_id: owner.and_then(|owner| owner.id),
            owner_avatar: None,
            published_at: None,
            stats: None,
            staff: Vec::new(),
            warning: self.preview.clone(),
            description: season.description.clone(),
            cover: self.cover.clone().or_else(|| season.cover.clone()),
            collection: None,
            interactive: false,
            redirected_episode: None,
            parts: self
                .cid
                .into_iter()
                .map(|cid| VideoPart {
                    number: NonZeroU32::MIN,
                    cid,
                    title: self.title.clone(),
                    duration: (self.duration_ms > 0)
                        .then(|| std::time::Duration::from_millis(self.duration_ms)),
                })
                .collect(),
            playback: self.cid.map(|_| ()).ok_or("哔哩哔哩未提供此分集的播放地址。"),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FollowStatus {
    #[default]
    Unfollowed,
    Plan,
    Watching,
    Finished,
}

impl FollowStatus {
    pub const FOLLOWING: [Self; 3] = [Self::Plan, Self::Watching, Self::Finished];

    pub fn label(self) -> &'static str {
        match self {
            Self::Unfollowed => "未关注",
            Self::Plan => "想看",
            Self::Watching => "在看",
            Self::Finished => "已看",
        }
    }
}

pub trait SeasonCatalog {
    fn season(&self, link: SeasonLink, cookie: Option<&HeaderValue>) -> Result<Season, RequestError>;

    fn related_seasons(
        &self,
        season_id: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<RelatedSeason>, RequestError>;
}

pub trait Seasons: SeasonCatalog {
    fn season_follow(
        &self,
        season: NonZeroU64,
        account: &VideoAccount<'_>,
    ) -> Result<FollowStatus, RequestError>;

    fn set_season_follow(
        &self,
        season: NonZeroU64,
        previous: FollowStatus,
        next: FollowStatus,
        account: &VideoAccount<'_>,
    ) -> Result<(), RequestError>;

    fn season_episode_relation(
        &self,
        episode: NonZeroU64,
        account: &VideoAccount<'_>,
    ) -> Result<Relation, RequestError>;

    fn triple_season_episode(
        &self,
        episode: NonZeroU64,
        account: &VideoAccount<'_>,
    ) -> Result<TripleOutcome, RequestError>;
}
