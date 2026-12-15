use app_core::space::content::{Live, Medal, Profile, Reservation, SpaceTab, Tab};

use std::num::NonZeroU64;

use chrono::{DateTime, Local};
use serde::Deserialize;

use super::{
    APP_PARAMS, CollectionId, ContentItem, ContentKind, ContentPage, LinkTarget, RequestError,
    SpaceClient,
    entries::{
        ArticleCollectionEntry, ArticleEntry, AudioEntry, CourseEntry, FavoriteEntry, Number,
        VideoCollectionEntry, VideoEntry, article_collection, comic, favorite, image, season, video,
    },
};

impl SpaceClient {
    fn profile_data(&self, uid: NonZeroU64) -> Result<ProfileData, RequestError> {
        let mid = uid.to_string();
        let mut query = Vec::from(APP_PARAMS);
        query.push(("vmid", &mid));
        self.get_app("https://app.bilibili.com/x/v2/space", &query)
    }

    pub fn mine_profile(&self) -> Result<Profile, RequestError> {
        let uid = self.auth()?.account().mid;
        Ok(self.profile_data(uid)?.into_profile(uid, None))
    }

    pub fn mine_banner(&self) -> Result<Option<String>, RequestError> {
        self.profile_banner(self.auth()?.account().mid)
    }

    pub fn mine_dynamic_count(&self) -> Result<u64, RequestError> {
        #[derive(Deserialize)]
        struct Stats {
            dynamic_count: u64,
        }
        let uid = self.auth()?.account().mid;
        let stats: Stats =
            self.get_for("/x/web-interface/nav/stat", LinkTarget::user_home(uid).as_str(), &[])?;
        Ok(stats.dynamic_count)
    }

    pub fn profile(&self, uid: NonZeroU64) -> Result<Profile, RequestError> {
        let data = self.profile_data(uid)?;
        let banner = self.profile_banner(uid).unwrap_or_else(|error| {
            let reason = match error {
                RequestError::Retryable(_) => "请求失败",
                RequestError::InvalidResponse(_) => "响应格式错误",
                RequestError::Unavailable(_) | RequestError::PlaybackRestricted(_) => "横幅不可用",
                RequestError::SignIn(_) => "需要登录",
            };
            eprintln!("无法读取用户空间横幅（UID {uid}）：{reason}");
            None
        });
        Ok(data.into_profile(uid, banner))
    }

    fn profile_banner(&self, uid: NonZeroU64) -> Result<Option<String>, RequestError> {
        let data: WebCard = self.get_for(
            "/x/web-interface/card",
            LinkTarget::user_home(uid).as_str(),
            &[("mid", &uid.to_string()), ("photo", "true")],
        )?;
        data.space
            .and_then(|space| space.large_image)
            .filter(|url| !url.trim().is_empty())
            .map(|url| {
                image(Some(url))
                    .ok_or_else(|| RequestError::InvalidResponse("空间横幅地址无效。".into()))
            })
            .transpose()
    }

    pub fn medals(&self, uid: NonZeroU64) -> Result<Vec<Medal>, RequestError> {
        self.auth()?;
        let data: MedalWall = self.get_for(
            "https://api.live.bilibili.com/xlive/web-ucenter/user/MedalWall",
            "https://live.bilibili.com/",
            &[("target_id", &uid.to_string())],
        )?;
        Ok(data
            .list
            .unwrap_or_default()
            .into_iter()
            .filter_map(medal_from_entry)
            .collect())
    }
}

#[derive(Deserialize)]
struct ProfileData {
    card: Card,
    tab2: Option<Vec<NativeTab>>,
    default_tab: Option<String>,
    live: Option<LiveInfo>,
    reservation_card_list: Option<Vec<ReservationInfo>>,
    medal: Option<u32>,
    archive: Option<PreviewList<VideoEntry>>,
    favourite2: Option<PreviewList<FavoriteEntry>>,
    coin_archive: Option<PreviewList<VideoEntry>>,
    like_archive: Option<PreviewList<VideoEntry>>,
    article: Option<ArticleSection>,
    audios: Option<PreviewList<AudioEntry>>,
    season: Option<PreviewList<VideoEntry>>,
    cheese: Option<PreviewList<CourseEntry>>,
    comic: Option<PreviewList<VideoEntry>>,
    ugc_season: Option<PreviewList<VideoCollectionEntry>>,
    series: Option<PreviewList<VideoCollectionEntry>>,
}

impl ProfileData {
    fn into_profile(self, uid: NonZeroU64, banner: Option<String>) -> Profile {
        let mut previews = Vec::new();
        push_preview(&mut previews, ContentKind::Videos, self.archive, video);
        push_preview(&mut previews, ContentKind::Favorites, self.favourite2, favorite);
        push_preview(&mut previews, ContentKind::RecentCoins, self.coin_archive, video);
        push_preview(&mut previews, ContentKind::RecentLikes, self.like_archive, video);
        let (articles, article_lists) = self
            .article
            .map_or((None, None), |section| (section.item, section.lists));
        push_items(
            &mut previews,
            ContentKind::Articles,
            articles
                .unwrap_or_default()
                .into_iter()
                .map(ArticleEntry::into_item)
                .collect(),
        );
        let has_article_collections = article_lists.as_ref().is_some_and(|lists| !lists.is_empty());
        push_items(
            &mut previews,
            ContentKind::ArticleCollections,
            article_lists
                .unwrap_or_default()
                .into_iter()
                .filter_map(article_collection)
                .collect(),
        );
        push_preview(&mut previews, ContentKind::Audio, self.audios, AudioEntry::into_item);
        push_preview(&mut previews, ContentKind::Bangumi, self.season, season);
        push_preview(&mut previews, ContentKind::Courses, self.cheese, CourseEntry::into_item);
        push_preview(&mut previews, ContentKind::Comics, self.comic, comic);
        let collections = preview_items(self.ugc_season)
            .into_iter()
            .chain(preview_items(self.series))
            .filter_map(VideoCollectionEntry::into_item)
            .collect();
        push_items(&mut previews, ContentKind::Collections, collections);
        let has_collections = previews.iter().any(|(kind, _)| *kind == ContentKind::Collections);
        let tabs = self
            .tab2
            .unwrap_or_default()
            .into_iter()
            .filter_map(|tab| tab.into_tab(has_article_collections, has_collections))
            .collect();

        Profile {
            uid,
            name: self.card.name,
            avatar: image(self.card.face),
            banner,
            description: self.card.sign.unwrap_or_default(),
            level: self.card.level_info.and_then(|level| level.current_level),
            following: self.card.attention,
            followers: self.card.fans,
            tabs,
            default_tab: self.default_tab.as_deref().and_then(space_tab),
            previews,
            live: self.live.and_then(LiveInfo::into_live),
            reservations: self
                .reservation_card_list
                .unwrap_or_default()
                .into_iter()
                .filter_map(ReservationInfo::into_reservation)
                .collect(),
            medals_visible: self.medal == Some(1),
        }
    }
}

#[derive(Deserialize)]
struct Card {
    name: String,
    face: Option<String>,
    sign: Option<String>,
    attention: Option<u64>,
    fans: Option<u64>,
    level_info: Option<Level>,
}

#[derive(Deserialize)]
struct Level {
    current_level: Option<u8>,
}

#[derive(Deserialize)]
struct WebCard {
    space: Option<WebSpaceImages>,
}

#[derive(Deserialize)]
struct WebSpaceImages {
    #[serde(rename = "l_img")]
    large_image: Option<String>,
}

#[derive(Deserialize)]
struct NativeTab {
    param: Option<String>,
    title: Option<String>,
    items: Option<Vec<NativeTab>>,
    season_id: Option<Number>,
    series_id: Option<Number>,
}

impl NativeTab {
    fn into_tab(self, has_article_collections: bool, has_collections: bool) -> Option<Tab> {
        let kind = space_tab(self.param.as_deref()?)?;
        let mut tab = Tab {
            kind,
            sections: Vec::new(),
            collections: Vec::new(),
        };
        match kind {
            SpaceTab::Home => {}
            SpaceTab::Dynamics => tab.sections.push(ContentKind::Dynamics),
            SpaceTab::Favorites => tab
                .sections
                .extend([ContentKind::Favorites, ContentKind::FavoriteSubscriptions]),
            SpaceTab::Bangumi => tab.sections.push(ContentKind::Bangumi),
            SpaceTab::Courses => tab.sections.push(ContentKind::Courses),
            SpaceTab::Uploads => {
                for section in self.items.unwrap_or_default() {
                    section.collect(&mut tab, has_article_collections);
                }
                if has_collections {
                    add_section(&mut tab, ContentKind::Collections);
                }
            }
        }
        Some(tab)
    }

    fn collect(self, tab: &mut Tab, has_article_collections: bool) {
        match self.param.as_deref() {
            Some("video") => add_section(tab, ContentKind::Videos),
            Some("charging_video") => add_section(tab, ContentKind::ChargingVideos),
            Some("article" | "opus") => {
                add_section(tab, ContentKind::Articles);
                if has_article_collections {
                    add_section(tab, ContentKind::ArticleCollections);
                }
            }
            Some("audio") => add_section(tab, ContentKind::Audio),
            Some("comic") => add_section(tab, ContentKind::Comics),
            Some("ugcSeason" | "season_video" | "series") => {
                let id = self
                    .season_id
                    .as_ref()
                    .and_then(Number::get)
                    .map(CollectionId::Season)
                    .or_else(|| self.series_id.as_ref().and_then(Number::get).map(CollectionId::Series));
                if let (Some(id), Some(title)) = (id, self.title) {
                    tab.collections.push((title, id));
                }
                add_section(tab, ContentKind::Collections);
            }
            _ => {}
        }
        for child in self.items.unwrap_or_default() {
            child.collect(tab, has_article_collections);
        }
    }
}

#[derive(Deserialize)]
struct PreviewList<T> {
    item: Option<Vec<T>>,
}

#[derive(Deserialize)]
struct ArticleSection {
    item: Option<Vec<ArticleEntry>>,
    lists: Option<Vec<ArticleCollectionEntry>>,
}

fn preview_items<T>(list: Option<PreviewList<T>>) -> Vec<T> {
    list.and_then(|list| list.item).unwrap_or_default()
}

fn push_preview<T>(
    previews: &mut Vec<(ContentKind, ContentPage)>,
    kind: ContentKind,
    list: Option<PreviewList<T>>,
    map: impl Fn(T) -> ContentItem,
) {
    push_items(previews, kind, preview_items(list).into_iter().map(map).collect());
}

fn push_items(
    previews: &mut Vec<(ContentKind, ContentPage)>,
    kind: ContentKind,
    items: Vec<ContentItem>,
) {
    if !items.is_empty() {
        previews.push((kind, ContentPage::done(items)));
    }
}

#[derive(Deserialize)]
struct LiveInfo {
    roomid: Option<u64>,
    title: Option<String>,
    #[serde(rename = "liveStatus")]
    live_status: Option<u8>,
}

impl LiveInfo {
    fn into_live(self) -> Option<Live> {
        Some(Live {
            room: NonZeroU64::new(self.roomid?)?,
            title: self.title.unwrap_or_default(),
            online: self.live_status == Some(1),
        })
    }
}

#[derive(Deserialize)]
struct ReservationInfo {
    name: Option<String>,
    live_plan_start_time: Option<i64>,
    desc_text_1: Option<ReservationText>,
    dynamic_id: Option<Number>,
}

#[derive(Deserialize)]
struct ReservationText {
    text: Option<String>,
}

impl ReservationInfo {
    fn into_reservation(self) -> Option<Reservation> {
        let time = self
            .desc_text_1
            .and_then(|description| description.text)
            .filter(|time| !time.is_empty())
            .or_else(|| {
                let timestamp = self.live_plan_start_time.filter(|time| *time > 0)?;
                Some(
                    DateTime::from_timestamp(timestamp, 0)?
                        .with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string(),
                )
            });
        let url =
            self.dynamic_id.as_ref().and_then(Number::get).and_then(|id| {
                match LinkTarget::parse(&format!("https://www.bilibili.com/opus/{id}")) {
                    Some(LinkTarget::Page(url)) => Some(url),
                    _ => None,
                }
            });
        Some(Reservation { title: self.name?, time, url })
    }
}

#[derive(Deserialize)]
struct MedalWall {
    list: Option<Vec<MedalEntry>>,
}

#[derive(Deserialize)]
struct MedalEntry {
    target_name: Option<String>,
    target_icon: Option<String>,
    uinfo_medal: Option<MedalInfo>,
}

#[derive(Deserialize)]
struct MedalInfo {
    name: Option<String>,
    level: Option<u32>,
    ruid: Option<Number>,
    is_light: Option<u8>,
}

fn space_tab(param: &str) -> Option<SpaceTab> {
    Some(match param {
        "home" => SpaceTab::Home,
        "dynamic" => SpaceTab::Dynamics,
        "video" | "contribute" => SpaceTab::Uploads,
        "favorite" => SpaceTab::Favorites,
        "bangumi" => SpaceTab::Bangumi,
        "cheese" => SpaceTab::Courses,
        _ => return None,
    })
}

fn add_section(tab: &mut Tab, kind: ContentKind) {
    if !tab.sections.contains(&kind) {
        tab.sections.push(kind);
    }
}

fn medal_from_entry(entry: MedalEntry) -> Option<Medal> {
    let medal = entry.uinfo_medal?;
    if medal.is_light == Some(0) {
        return None;
    }
    Some(Medal {
        creator: entry.target_name.filter(|s| !s.trim().is_empty()),
        avatar: image(entry.target_icon),
        name: medal.name?,
        level: medal.level.unwrap_or_default(),
        user: medal.ruid.as_ref().and_then(Number::get),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medal_keeps_creator_separate_from_badge() {
        let entry = serde_json::from_value(serde_json::json!({
            "target_name":"主播", "target_icon":"https://i0.hdslb.com/test.jpg",
            "uinfo_medal":{"name":"粉丝牌","level":12,"ruid":42,"is_light":1}
        }))
        .unwrap();
        let medal = medal_from_entry(entry).unwrap();
        assert_eq!(medal.name, "粉丝牌");
        assert_eq!(medal.level, 12);
        assert_eq!(medal.user, NonZeroU64::new(42));
        assert_eq!(medal.creator.as_deref(), Some("主播"));
        assert!(medal.avatar.is_some());
    }
}
