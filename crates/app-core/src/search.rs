use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

use chrono::{DateTime, Days, NaiveDate, TimeZone, Utc};
use http::HeaderValue;

use crate::{
    Application, RequestError,
    accounts::{AccountScope, Purpose, account_cookie},
    links::LinkTarget,
    pgc_browse::BrowseKind,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Category {
    #[default]
    All,
    Bangumi,
    Film,
    Live,
    User,
    Article,
}

impl Category {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Bangumi,
        Self::Film,
        Self::Live,
        Self::User,
        Self::Article,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::All => "综合",
            Self::Bangumi => "番剧",
            Self::Film => "影视",
            Self::Live => "直播间",
            Self::User => "用户",
            Self::Article => "专栏",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentSort {
    Views,
    Published,
    Danmaku,
    Favorites,
    Comments,
    Likes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoDuration {
    UnderTenMinutes,
    TenToThirtyMinutes,
    ThirtyToSixtyMinutes,
    OverSixtyMinutes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoRegion {
    Animation,
    Bangumi,
    ChineseAnimation,
    Music,
    Dance,
    Games,
    Knowledge,
    Technology,
    Sports,
    Cars,
    Life,
    Food,
    Animals,
    Kichiku,
    Fashion,
    News,
    Entertainment,
    Film,
    Documentaries,
    Movies,
    Series,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArticleRegion {
    Animation,
    Games,
    Film,
    Life,
    Interests,
    LightNovels,
    Technology,
    Notes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserKind {
    Creator,
    Regular,
    Verified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserSort {
    MostFollowers,
    FewestFollowers,
    HighestLevel,
    LowestLevel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub order: Option<ContentSort>,
    pub duration: Option<VideoDuration>,
    pub video_region: Option<VideoRegion>,
    pub published: Option<PublishedRange>,
    pub user_kind: Option<UserKind>,
    pub user_sort: Option<UserSort>,
    pub article_region: Option<ArticleRegion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishedRange {
    begin: u64,
    end: u64,
}

impl PublishedRange {
    pub fn for_local_dates(start: NaiveDate, end: NaiveDate, timezone: &impl TimeZone) -> Option<Self> {
        if start > end {
            return None;
        }
        let begin = timezone
            .from_local_datetime(&start.and_hms_opt(0, 0, 0)?)
            .earliest()?
            .timestamp()
            .try_into()
            .ok()?;
        let end = timezone
            .from_local_datetime(&end.and_hms_opt(23, 59, 59)?)
            .latest()?
            .timestamp()
            .try_into()
            .ok()?;
        (begin <= end).then_some(Self { begin, end })
    }

    pub fn recent_local_days<Tz: TimeZone>(now: DateTime<Tz>, days: u64) -> Option<Self> {
        let end = now.date_naive();
        let start = end.checked_sub_days(Days::new(days.checked_sub(1)?))?;
        Self::for_local_dates(start, end, &now.timezone())
    }

    pub fn begin_unix_seconds(self) -> u64 {
        self.begin
    }

    pub fn inclusive_end_unix_seconds(self) -> u64 {
        self.end
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchItem {
    pub target: LinkTarget,
    pub title: String,
    pub kind: SearchKind,
    pub cover: Option<String>,
    pub uid: Option<NonZeroU64>,
}

impl SearchItem {
    pub fn video(&self) -> Option<&SearchVideo> {
        match &self.kind {
            SearchKind::Video(video) => Some(video),
            _ => None,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum SearchKind {
    Video(SearchVideo),
    Season(SearchSeason),
    Live(SearchLive),
    User(SearchUser),
    Article { subtitle: String },
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchVideo {
    pub author: Option<String>,
    pub duration: Option<Duration>,
    pub views: Option<u64>,
    pub published: Option<DateTime<Utc>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchSeason {
    pub category: BrowseKind,
    pub kind: Option<String>,
    pub episodes: Option<String>,
    pub synopsis: Option<String>,
    pub score: Option<f64>,
    pub year: Option<i32>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchLive {
    pub room: NonZeroU64,
    pub is_live: Option<bool>,
    pub viewers: Option<u64>,
    pub author: Option<String>,
    pub category: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchUser {
    pub followers: Option<u64>,
    pub videos: Option<u64>,
    pub bio: Option<String>,
}

pub struct SearchPage {
    pub items: Vec<SearchItem>,
    pub has_next: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchDefault {
    pub label: String,
    pub action: SearchDefaultAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchDefaultAction {
    Search(String),
    Open(LinkTarget),
}

pub trait Search {
    fn search(
        &self,
        keyword: &str,
        category: Category,
        filters: Filters,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<SearchPage, RequestError>;

    fn search_suggestions(
        &self,
        keyword: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<String>, RequestError>;

    fn search_hot(&self, cookie: Option<&HeaderValue>) -> Result<Vec<String>, RequestError>;

    fn search_discovery(&self, cookie: Option<&HeaderValue>) -> Result<Vec<String>, RequestError>;

    fn search_default(
        &self,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<SearchDefault>, RequestError>;
}

impl Application {
    pub fn search_cookie(&self, anonymous: bool) -> Result<Option<HeaderValue>, RequestError> {
        if anonymous {
            return Ok(None);
        }
        let (session, buvid) = self
            .read_account(Purpose::Recommendations, AccountScope::IncludeGuest)
            .and_then(|account| account.require_saved("所选账号已退出，请重试。"))
            .map_err(|error| RequestError::Retryable(format!("无法读取搜索账号。{error}")))?;
        Ok(account_cookie(session.as_ref(), buvid.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn recent_intervals_include_today_through_its_last_local_second() {
        let timezone = FixedOffset::east_opt(8 * 3_600).unwrap();
        let now = timezone.with_ymd_and_hms(2026, 12, 2, 1, 58, 3).unwrap();
        for (days, begin) in [(1, 1_796_140_800), (7, 1_795_622_400), (180, 1_780_675_200)] {
            let range = PublishedRange::recent_local_days(now, days).unwrap();
            assert_eq!(range.begin_unix_seconds(), begin);
            assert_eq!(range.inclusive_end_unix_seconds(), 1_796_227_199);
        }
        assert!(PublishedRange::recent_local_days(now, 0).is_none());
    }

    #[test]
    fn custom_publication_bounds_accept_one_day_and_reject_reversed_or_pre_epoch_dates() {
        let timezone = FixedOffset::east_opt(8 * 3_600).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let range = PublishedRange::for_local_dates(day, day, &timezone).unwrap();
        assert_eq!(range.begin_unix_seconds(), 1_796_140_800);
        assert_eq!(range.inclusive_end_unix_seconds(), 1_796_227_199);
        assert!(PublishedRange::for_local_dates(day.succ_opt().unwrap(), day, &timezone).is_none());
        let epoch_day = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        assert!(PublishedRange::for_local_dates(epoch_day, day, &timezone).is_none());
    }
}
