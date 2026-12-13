use crate::{
    RequestError,
    list::{HistoryPosition, Progress},
    pgc::{FollowStatus, Season, SeasonKind, SeasonLink, SeasonResume},
    snapshots::{self, SnapshotStore},
    video::VideoAccount,
};
use chrono::{DateTime, Utc};
use http::HeaderValue;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

const RECENT_HISTORY_PAGES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BrowseKind {
    Anime,
    Film,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FilmCategory {
    #[default]
    All,
    Movie,
    Series,
    Documentary,
    Variety,
}

impl FilmCategory {
    pub const ALL: [Self; 5] = [Self::All, Self::Movie, Self::Series, Self::Documentary, Self::Variety];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Movie => "电影",
            Self::Series => "电视剧",
            Self::Documentary => "纪录片",
            Self::Variety => "综艺",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IndexCategory {
    Anime,
    Film(FilmCategory),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct PgcCard {
    pub target: SeasonLink,
    pub season_id: Option<NonZeroU64>,
    pub title: String,
    pub cover: Option<String>,
    pub badge: Option<String>,
    pub details: Vec<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CardPage {
    pub cards: Vec<PgcCard>,
    pub has_next: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowFilter {
    All,
    #[default]
    Watching,
    Plan,
    Finished,
}

impl FollowFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Watching, Self::Plan, Self::Finished];

    pub fn status(self) -> Option<FollowStatus> {
        match self {
            Self::All => None,
            Self::Watching => Some(FollowStatus::Watching),
            Self::Plan => Some(FollowStatus::Plan),
            Self::Finished => Some(FollowStatus::Finished),
        }
    }

    pub fn matches(self, status: FollowStatus) -> bool {
        status != FollowStatus::Unfollowed && self.status().is_none_or(|selected| selected == status)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FollowSort {
    #[default]
    LastWatched,
    LastUpdated,
    FollowedAt,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq)]
pub struct FollowedSeason {
    pub id: NonZeroU64,
    pub card: PgcCard,
    pub status: FollowStatus,
    pub total: Option<NonZeroU32>,
    pub latest: Option<NonZeroU32>,
    pub ongoing: bool,
    pub unread: bool,
    pub updated_at: Option<DateTime<Utc>>,
    pub position: Option<FollowPosition>,
    pub watch: Option<PgcWatch>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct FollowPosition {
    pub episode: NonZeroU32,
    pub elapsed: Option<Duration>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PgcWatch {
    pub season: NonZeroU64,
    pub episode: NonZeroU64,
    pub number: Option<NonZeroU32>,
    pub viewed_at: DateTime<Utc>,
    pub progress: Option<Progress>,
    pub duration: Option<Duration>,
}

#[derive(Clone, Copy)]
pub struct FollowResume {
    pub account: NonZeroU64,
    pub watch: Option<PgcWatch>,
    pub position: Option<FollowPosition>,
}

impl FollowResume {
    pub fn select(self, season: &mut Season, playback_account: Option<NonZeroU64>) -> Option<Duration> {
        let remote = season.resume.filter(|_| playback_account == Some(self.account));
        let history = self.watch.map(|watch| SeasonResume {
            episode: watch.episode,
            elapsed: watch.progress.map(Progress::start),
        });
        for resume in remote.into_iter().chain(history) {
            if let Some(selection) = season.sections.iter().enumerate().find_map(|(section, group)| {
                group
                    .episodes
                    .iter()
                    .position(|episode| episode.id == resume.episode && episode.bvid.is_some())
                    .map(|index| (section, index))
            }) {
                season.selected = Some(selection);
                return resume
                    .elapsed
                    .or_else(|| history.filter(|watch| watch.episode == resume.episode)?.elapsed);
            }
        }
        let position = self.position?;
        let index = usize::try_from(position.episode.get() - 1).ok()?;
        season.sections.first()?.episodes.get(index)?.bvid.as_ref()?;
        season.selected = Some((0, index));
        position.elapsed
    }
}

impl FollowedSeason {
    pub fn position(&self) -> Option<FollowPosition> {
        self.watch
            .and_then(|watch| {
                Some(FollowPosition {
                    episode: watch.number?,
                    elapsed: match watch.progress {
                        Some(Progress::Elapsed(elapsed)) => Some(elapsed),
                        _ => None,
                    },
                })
            })
            .or(self.position)
    }

    pub fn has_update(&self) -> bool {
        self.ongoing
            && (self.status != FollowStatus::Finished || self.unread)
            && match (self.latest, self.position()) {
                (Some(latest), Some(position)) => position.episode < latest,
                _ => self.unread,
            }
    }

    pub fn is_complete(&self) -> bool {
        self.status == FollowStatus::Finished
            || (!self.ongoing
                && self.total.is_some_and(|total| {
                    self.watch.is_some_and(|watch| {
                        watch.progress == Some(Progress::Completed)
                            && watch.number.is_some_and(|episode| episode >= total)
                    })
                }))
    }

    pub fn completion(&self) -> Option<f32> {
        if self.is_complete() {
            return Some(1.);
        }
        let total = self.total?.get();
        let watched = self.position().map_or(0., |position| {
            let fraction = self
                .watch
                .filter(|watch| watch.number == Some(position.episode))
                .map_or(0., |watch| match (watch.progress, watch.duration) {
                    (Some(Progress::Completed), _) => 1.,
                    (Some(Progress::Elapsed(elapsed)), Some(duration)) if !duration.is_zero() => {
                        elapsed.div_duration_f32(duration).min(1.)
                    }
                    _ => 0.,
                });
            (position.episode.get() - 1) as f32 + fraction
        });
        Some((watched / total as f32).min(1.))
    }
}

pub struct FollowPage {
    pub items: Vec<FollowedSeason>,
    pub has_next: bool,
}

pub struct PgcWatchPage {
    pub items: Vec<PgcWatch>,
    pub next: Option<HistoryPosition>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct FollowLibrary {
    pub account: NonZeroU64,
    pub items: Vec<FollowedSeason>,
    #[serde(skip)]
    pub history_error: Option<RequestError>,
}

#[derive(Clone)]
pub struct FollowChange {
    pub account: NonZeroU64,
    pub id: NonZeroU64,
    pub status: FollowStatus,
    pub kind: Option<BrowseKind>,
    entry: Option<FollowedSeason>,
}

impl FollowChange {
    pub fn new(
        account: NonZeroU64,
        id: NonZeroU64,
        status: FollowStatus,
        kind: Option<BrowseKind>,
    ) -> Self {
        Self { account, id, status, kind, entry: None }
    }

    pub fn with_card(
        account: NonZeroU64,
        id: NonZeroU64,
        status: FollowStatus,
        kind: BrowseKind,
        card: PgcCard,
    ) -> Self {
        let mut change = Self::new(account, id, status, Some(kind));
        if status != FollowStatus::Unfollowed {
            change.entry = Some(FollowedSeason {
                id,
                card,
                status,
                total: None,
                latest: None,
                ongoing: false,
                unread: false,
                updated_at: None,
                position: None,
                watch: None,
            });
        }
        change
    }

    pub fn for_season(account: NonZeroU64, season: &Season, status: FollowStatus) -> Self {
        let kind = match season.kind {
            SeasonKind::Anime => Some(BrowseKind::Anime),
            SeasonKind::Film => Some(BrowseKind::Film),
            SeasonKind::Course => None,
        };
        let Some(kind) = kind else {
            return Self::new(account, season.id, status, None);
        };
        let mut change = Self::with_card(
            account,
            season.id,
            status,
            kind,
            PgcCard {
                target: SeasonLink::Season(season.id),
                season_id: Some(season.id),
                title: season.title.clone(),
                cover: season.cover.clone(),
                badge: None,
                details: season.update.iter().cloned().collect(),
            },
        );
        if let Some(entry) = &mut change.entry {
            let episodes = season.sections.first().map(|section| &section.episodes);
            entry.position = season.resume.and_then(|resume| {
                let index = episodes?.iter().position(|episode| episode.id == resume.episode)?;
                Some(FollowPosition {
                    episode: NonZeroU32::new(u32::try_from(index).ok()?.checked_add(1)?)?,
                    elapsed: resume.elapsed,
                })
            });
            entry.latest =
                episodes.and_then(|episodes| NonZeroU32::new(u32::try_from(episodes.len()).ok()?));
        }
        change
    }

    pub fn apply(&self, kind: BrowseKind, library: &mut FollowLibrary) -> bool {
        if library.account != self.account || self.kind.is_some_and(|target| target != kind) {
            return false;
        }
        if let Some(index) = library.items.iter().position(|item| item.id == self.id) {
            if self.status == FollowStatus::Unfollowed {
                library.items.remove(index);
                return true;
            }
            if library.items[index].status != self.status {
                library.items[index].status = self.status;
                return true;
            }
        } else if let Some(entry) = &self.entry {
            library.items.insert(0, entry.clone());
            return true;
        }
        false
    }

    pub fn write_through(&self, store: &dyn SnapshotStore, revision: u64) {
        for kind in [BrowseKind::Anime, BrowseKind::Film] {
            if self.kind.is_some_and(|target| target != kind) {
                continue;
            }
            let key = snapshots::follows(kind, self.account);
            if let Some(mut library) = key.read(store).into_value()
                && self.apply(kind, &mut library)
            {
                key.write_at(store, revision, &library);
            }
        }
    }
}

pub struct FollowWatchHistory {
    watches: HashMap<NonZeroU64, PgcWatch>,
    error: Option<RequestError>,
}

impl FollowWatchHistory {
    pub fn is_complete(&self) -> bool {
        self.error.is_none()
    }
}

impl FollowLibrary {
    pub fn select(
        &self,
        filter: FollowFilter,
        updates_only: bool,
        sort: FollowSort,
    ) -> Vec<&FollowedSeason> {
        let mut items: Vec<_> = self
            .items
            .iter()
            .filter(|item| filter.matches(item.status) && (!updates_only || item.has_update()))
            .collect();
        match sort {
            FollowSort::LastWatched => {
                items.sort_by_key(|item| Reverse(item.watch.map(|watch| watch.viewed_at)));
            }
            FollowSort::LastUpdated => items.sort_by_key(|item| Reverse(item.updated_at)),
            FollowSort::FollowedAt => {}
        }
        items
    }

    pub fn load(
        directory: &dyn SeasonDirectory,
        kind: BrowseKind,
        account: &VideoAccount<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<Self>, RequestError> {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut page = NonZeroU32::MIN;
        loop {
            if cancelled() {
                return Ok(None);
            }
            let result =
                directory.pgc_follows(kind, page.get().into(), account.mid, account.cookie, None)?;
            let before = seen.len();
            items.extend(result.items.into_iter().filter(|item| seen.insert(item.id)));
            if !result.has_next {
                break;
            }
            if before == seen.len() {
                return Err(RequestError::InvalidResponse("哔哩哔哩重复返回了同一页追番。".into()));
            }
            page = page
                .checked_add(1)
                .ok_or_else(|| RequestError::InvalidResponse("追番页码超出范围。".into()))?;
        }

        Ok(Some(Self { account: account.mid, items, history_error: None }))
    }

    pub fn watch_history(
        directory: &dyn SeasonDirectory,
        cookie: &HeaderValue,
        mut seasons: HashSet<NonZeroU64>,
        cancelled: impl Fn() -> bool,
    ) -> FollowWatchHistory {
        let mut history = FollowWatchHistory { watches: HashMap::new(), error: None };
        let mut positions = Vec::new();
        for _ in 0..RECENT_HISTORY_PAGES {
            if seasons.is_empty() || cancelled() {
                break;
            }
            let result = match directory.pgc_watch_page(positions.last().copied(), cookie) {
                Ok(result) => result,
                Err(error) => {
                    history.error = Some(error);
                    break;
                }
            };
            for watch in result.items {
                if seasons.remove(&watch.season) {
                    history.watches.insert(watch.season, watch);
                }
            }
            let Some(next) = result.next.filter(|next| !positions.contains(next)) else {
                break;
            };
            positions.push(next);
        }
        history
    }

    pub fn merge_history(&mut self, mut history: FollowWatchHistory) {
        for item in &mut self.items {
            item.watch = history.watches.remove(&item.id);
        }
        self.history_error = history.error;
    }
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AirDay {
    pub timestamp: u64,
    pub date: String,
    pub weekday: u8,
    pub today: bool,
    pub cards: Vec<PgcCard>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize, Default, PartialEq, Eq)]
pub struct IndexFilters(pub Vec<IndexGroup>);

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct IndexGroup {
    name: String,
    field: IndexField,
    #[serde(deserialize_with = "index_options")]
    options: Vec<IndexOption>,
    #[serde(skip)]
    selected: usize,
}

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum IndexField {
    Order,
    Region,
    Style,
    Year,
    Status,
    Version,
    Filter(String),
}

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct IndexOption {
    pub name: String,
    pub keyword: String,
    pub sort: Option<String>,
}

fn index_options<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<IndexOption>, D::Error> {
    let options: Vec<IndexOption> = serde::Deserialize::deserialize(deserializer)?;
    if options.is_empty() {
        return Err(serde::de::Error::custom("empty index group"));
    }
    Ok(options)
}

impl IndexGroup {
    const DEFAULT_SELECTION: usize = 0;

    pub fn new(name: String, field: IndexField, options: Vec<IndexOption>) -> Option<Self> {
        if options.is_empty() {
            return None;
        }
        Some(Self {
            name,
            field,
            options,
            selected: Self::DEFAULT_SELECTION,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn field(&self) -> &IndexField {
        &self.field
    }

    pub fn selected_option(&self) -> &IndexOption {
        &self.options[self.selected]
    }

    pub fn active_option(&self) -> Option<&IndexOption> {
        (self.selected != Self::DEFAULT_SELECTION).then(|| self.selected_option())
    }

    pub fn options(&self) -> impl Iterator<Item = &str> {
        self.options.iter().map(|option| option.name.as_str())
    }

    pub fn selected(&self) -> usize {
        self.selected
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct IndexPageSnapshot {
    filters: IndexFilters,
    page: CardPage,
}

impl IndexPageSnapshot {
    pub fn new(filters: IndexFilters, page: CardPage) -> Self {
        Self { filters, page }
    }

    pub fn for_query(self, filters: &IndexFilters) -> Option<CardPage> {
        self.filters.same_query(filters).then_some(self.page)
    }
}

impl IndexFilters {
    pub fn is_default(&self) -> bool {
        self.0.iter().all(|group| group.active_option().is_none())
    }

    pub fn retain_selections(&mut self, previous: &Self) {
        for group in &mut self.0 {
            if let Some(option) = previous
                .0
                .iter()
                .find(|prior| prior.field == group.field)
                .and_then(IndexGroup::active_option)
                && let Some(selected) = group.options.iter().position(|candidate| {
                    candidate.keyword == option.keyword && candidate.sort == option.sort
                })
            {
                group.selected = selected;
            }
        }
    }

    pub fn same_query(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().all(|group| {
                other.0.iter().any(|prior| {
                    let option = group.selected_option();
                    let selected = prior.selected_option();
                    group.field == prior.field
                        && option.keyword == selected.keyword
                        && option.sort == selected.sort
                })
            })
    }

    pub fn groups(&self) -> &[IndexGroup] {
        &self.0
    }

    pub fn select(&mut self, group: usize, option: usize) -> bool {
        let Some(group) = self.0.get_mut(group) else {
            return false;
        };
        if option >= group.options.len() || option == group.selected {
            return false;
        }
        group.selected = option;
        true
    }

    pub fn reset(&mut self) -> bool {
        let mut changed = false;
        for group in &mut self.0 {
            if !matches!(group.field, IndexField::Order) && group.active_option().is_some() {
                group.selected = IndexGroup::DEFAULT_SELECTION;
                changed = true;
            }
        }
        changed
    }
}

pub trait SeasonDirectory {
    fn pgc_recommendations(
        &self,
        kind: BrowseKind,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<CardPage, RequestError>;

    fn pgc_watch_page(
        &self,
        after: Option<HistoryPosition>,
        cookie: &HeaderValue,
    ) -> Result<PgcWatchPage, RequestError>;

    fn pgc_index_filters(
        &self,
        category: IndexCategory,
        cookie: Option<&HeaderValue>,
    ) -> Result<IndexFilters, RequestError>;

    fn pgc_index_page(
        &self,
        category: IndexCategory,
        filters: &IndexFilters,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<CardPage, RequestError>;

    fn pgc_follows(
        &self,
        kind: BrowseKind,
        page: u64,
        uid: NonZeroU64,
        cookie: &HeaderValue,
        status: Option<FollowStatus>,
    ) -> Result<FollowPage, RequestError>;

    fn pgc_schedule(&self, cookie: Option<&HeaderValue>) -> Result<Vec<AirDay>, RequestError>;
}
