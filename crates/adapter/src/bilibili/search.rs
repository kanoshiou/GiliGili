use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

use app_core::{
    article::ArticleSource,
    bili_image_host, original_image_url,
    pgc_browse::BrowseKind,
    search::{
        ArticleRegion, Category, ContentSort, Filters, PublishedRange, Search, SearchDefault,
        SearchDefaultAction, SearchItem, SearchKind, SearchLive, SearchPage, SearchSeason, SearchUser,
        SearchVideo, UserKind, UserSort, VideoDuration, VideoRegion,
    },
};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};

use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};

use serde_json::value::RawValue;

use http::{HeaderValue, header};

use url::Url;

use super::{
    Api, Envelope, Origin, RequestError, SEARCH_SITE, api_error, cover_url, http_error,
    links::{Bvid, LinkTarget, VideoId, VideoLink},
    network::{HttpError, ResponseRead},
};

impl Api {
    fn search_data<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        referer: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<T>, SearchResponseError> {
        let mut request = self
            .transport
            .get(url)
            .no_redirect()
            .query_pairs(query.iter().copied())
            .header(header::ORIGIN, SEARCH_SITE)
            .header(header::REFERER, referer)
            .header(header::ACCEPT, "application/json");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }

        let mut response = request.call().map_err(SearchResponseError::Http)?;
        if !response.status().is_success() {
            return Err(SearchResponseError::Http(HttpError::StatusCode(response.status().as_u16())));
        }
        let envelope: Envelope<Box<RawValue>> =
            response.read_json().map_err(SearchResponseError::Http)?;
        self.transport.observe_api_code(response.url(), envelope.code);
        decode(envelope)
    }
}

impl Search for Api {
    fn search(
        &self,
        keyword: &str,
        category: Category,
        filters: Filters,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<SearchPage, RequestError> {
        let user_sort = filters.user_sort.map(user_sort);
        let order = match category {
            Category::User => user_sort.map(|(order, _)| order),
            _ => filters.order.map(content_sort),
        };
        let duration = filters.duration.map(video_duration);
        let region = filters.video_region.map(video_region);
        let filtered_video = category == Category::All
            && (order.is_some()
                || duration.is_some()
                || region.is_some()
                || filters.published.is_some());
        let search_type = if filtered_video {
            "video"
        } else {
            search_type(category)
        };
        let endpoint = if search_type == "all" {
            "/x/web-interface/wbi/search/all/v2"
        } else {
            "/x/web-interface/wbi/search/type"
        };
        let mut query = vec![
            ("keyword", keyword.to_owned()),
            ("page", page.to_string()),
            ("page_size", "20".into()),
            ("platform", "pc".into()),
            ("web_location", "1430654".into()),
            ("search_type", search_type.into()),
        ];
        if matches!(category, Category::All | Category::User | Category::Article)
            && let Some(order) = order
        {
            query.push(("order", order.into()));
        }

        let numeric = match category {
            Category::All => &[
                ("duration", duration),
                ("tids", region),
                ("pubtime_begin_s", filters.published.map(PublishedRange::begin_unix_seconds)),
                (
                    "pubtime_end_s",
                    filters.published.map(PublishedRange::inclusive_end_unix_seconds),
                ),
            ][..],
            Category::User => &[
                ("user_type", filters.user_kind.map(user_kind)),
                ("order_sort", user_sort.map(|(_, direction)| direction)),
            ],
            Category::Article => &[("category_id", filters.article_region.map(article_region))],
            _ => &[],
        };
        query.extend(
            numeric
                .iter()
                .filter_map(|(key, value)| value.map(|value| (*key, value.to_string()))),
        );

        let mut referer = Origin::Search.with_path(search_type);
        referer.query_pairs_mut().append_pair("keyword", keyword);
        let mut url = Origin::Api.with_path(endpoint);
        self.transport.check_cooldown(&url).map_err(http_error)?;
        let query = self.sign_wbi_query(query, cookie).map_err(|error| {
            eprintln!("Bilibili search {search_type} page {page}, signing: {}", error.diagnostic());
            RequestError::from(error)
        })?;
        url.query_pairs_mut().extend_pairs(query);
        let data: Results = self
            .search_data(url.as_str(), &[], referer.as_str(), cookie)
            .map_err(|error| {
                eprintln!("Bilibili search {search_type} page {page}, results: {}", error.diagnostic());
                RequestError::from(error)
            })?
            .unwrap_or_default();
        Ok(data.into_page(page.get()))
    }

    fn search_suggestions(
        &self,
        keyword: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<String>, RequestError> {
        let data: SuggestData = self
            .search_data(
                concat!("https://api.bilibili.com", "/x/web-interface/suggest"),
                &[
                    ("term", keyword),
                    ("highlight", "0"),
                    ("spmid", "333.1365"),
                    ("web_location", "333.1365"),
                ],
                SEARCH_SITE,
                cookie,
            )?
            .unwrap_or_default();
        Ok(data
            .result
            .and_then(|result| result.tag)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| item.value.or(item.term).and_then(|word| nonempty(&word)))
            .collect())
    }

    fn search_hot(&self, cookie: Option<&HeaderValue>) -> Result<Vec<String>, RequestError> {
        let data: Words = self
            .search_data(
                "https://api.bilibili.com/x/v2/search/trending/ranking",
                &[("limit", "30")],
                SEARCH_SITE,
                cookie,
            )?
            .unwrap_or_default();
        Ok(words(
            data.top_list
                .into_iter()
                .flatten()
                .chain(data.list.into_iter().flatten()),
        ))
    }

    fn search_discovery(&self, cookie: Option<&HeaderValue>) -> Result<Vec<String>, RequestError> {
        let data: Words = self
            .search_data(
                "https://app.bilibili.com/x/v2/search/recommend",
                &[
                    ("build", "8430300"),
                    ("channel", "master"),
                    ("version", "8.43.0"),
                    ("c_locale", "zh_CN"),
                    ("mobi_app", "android"),
                    ("platform", "android"),
                    ("s_locale", "zh_CN"),
                    ("from", "2"),
                ],
                SEARCH_SITE,
                cookie,
            )?
            .unwrap_or_default();
        Ok(words(data.list.into_iter().flatten()))
    }

    fn search_default(
        &self,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<SearchDefault>, RequestError> {
        let data: Option<DefaultWord> = self
            .search_data(
                "https://app.bilibili.com/x/v2/search/defaultwords",
                &[
                    ("build", "8430300"),
                    ("channel", "master"),
                    ("version", "8.43.0"),
                    ("c_locale", "zh_CN"),
                    ("mobi_app", "android"),
                    ("platform", "android"),
                    ("s_locale", "zh_CN"),
                    ("from", "1"),
                ],
                SEARCH_SITE,
                cookie,
            )
            .map_err(|error| {
                eprintln!("Bilibili search default word: {}", error.diagnostic());
                RequestError::from(error)
            })?;
        Ok(data.and_then(DefaultWord::into_candidate))
    }
}

fn search_type(category: Category) -> &'static str {
    match category {
        Category::All => "all",
        Category::Bangumi => "media_bangumi",
        Category::Film => "media_ft",
        Category::Live => "live_room",
        Category::User => "bili_user",
        Category::Article => "article",
    }
}

fn content_sort(value: ContentSort) -> &'static str {
    match value {
        ContentSort::Views => "click",
        ContentSort::Published => "pubdate",
        ContentSort::Danmaku => "dm",
        ContentSort::Favorites => "stow",
        ContentSort::Comments => "scores",
        ContentSort::Likes => "attention",
    }
}

fn video_duration(value: VideoDuration) -> u64 {
    match value {
        VideoDuration::UnderTenMinutes => 1,
        VideoDuration::TenToThirtyMinutes => 2,
        VideoDuration::ThirtyToSixtyMinutes => 3,
        VideoDuration::OverSixtyMinutes => 4,
    }
}

fn video_region(value: VideoRegion) -> u64 {
    match value {
        VideoRegion::Animation => 1,
        VideoRegion::Bangumi => 13,
        VideoRegion::ChineseAnimation => 167,
        VideoRegion::Music => 3,
        VideoRegion::Dance => 129,
        VideoRegion::Games => 4,
        VideoRegion::Knowledge => 36,
        VideoRegion::Technology => 188,
        VideoRegion::Sports => 234,
        VideoRegion::Cars => 223,
        VideoRegion::Life => 160,
        VideoRegion::Food => 211,
        VideoRegion::Animals => 217,
        VideoRegion::Kichiku => 119,
        VideoRegion::Fashion => 155,
        VideoRegion::News => 202,
        VideoRegion::Entertainment => 5,
        VideoRegion::Film => 181,
        VideoRegion::Documentaries => 177,
        VideoRegion::Movies => 23,
        VideoRegion::Series => 11,
    }
}

fn article_region(value: ArticleRegion) -> u64 {
    match value {
        ArticleRegion::Animation => 2,
        ArticleRegion::Games => 1,
        ArticleRegion::Film => 28,
        ArticleRegion::Life => 3,
        ArticleRegion::Interests => 29,
        ArticleRegion::LightNovels => 16,
        ArticleRegion::Technology => 17,
        ArticleRegion::Notes => 41,
    }
}

fn user_kind(value: UserKind) -> u64 {
    match value {
        UserKind::Creator => 1,
        UserKind::Regular => 2,
        UserKind::Verified => 3,
    }
}

fn user_sort(value: UserSort) -> (&'static str, u64) {
    match value {
        UserSort::MostFollowers => ("fans", 0),
        UserSort::FewestFollowers => ("fans", 1),
        UserSort::HighestLevel => ("level", 0),
        UserSort::LowestLevel => ("level", 1),
    }
}

fn decode<T: DeserializeOwned>(
    envelope: Envelope<Box<RawValue>>,
) -> Result<Option<T>, SearchResponseError> {
    if envelope.code != 0 {
        return Err(SearchResponseError::Api(envelope.code, envelope.message));
    }
    let Some(data) = envelope.data else {
        return Ok(None);
    };
    let payload: Payload<T> =
        serde_json::from_str(data.get()).map_err(|error| SearchResponseError::Http(error.into()))?;
    if payload.v_voucher.is_some() {
        return Err(SearchResponseError::Voucher);
    }
    Ok(Some(payload.content))
}

#[derive(Debug)]
enum SearchResponseError {
    Http(HttpError),
    Api(i32, Option<String>),
    Voucher,
}

impl SearchResponseError {
    fn diagnostic(&self) -> String {
        match self {
            Self::Http(error) => error.diagnostic(),
            Self::Api(code, _) => format!("API code {code}"),
            Self::Voucher => "risk-control voucher".into(),
        }
    }
}

impl From<SearchResponseError> for RequestError {
    fn from(error: SearchResponseError) -> Self {
        match error {
            SearchResponseError::Http(HttpError::StatusCode(412 | 429))
            | SearchResponseError::Api(-352 | -412 | -429 | -509 | -799, _)
            | SearchResponseError::Voucher => risk_error(),
            SearchResponseError::Http(error) => http_error(error),
            SearchResponseError::Api(code, message) => api_error(code, message),
        }
    }
}

fn risk_error() -> RequestError {
    RequestError::Retryable("哔哩哔哩搜索触发了风控，请稍后重试。".into())
}

#[derive(Deserialize)]
struct Payload<T> {
    v_voucher: Option<IgnoredAny>,
    #[serde(flatten)]
    content: T,
}

#[derive(Default, Deserialize)]
struct Results {
    #[serde(rename = "numPages")]
    num_pages: Option<u32>,
    next: Option<u32>,
    result: Option<Vec<ResultRow>>,
}

impl Results {
    fn into_page(self, page: u32) -> SearchPage {
        let mut items = Vec::new();
        for row in self.result.into_iter().flatten() {
            match row {
                ResultRow::Item(entry) => items.extend(entry.into_item()),
                ResultRow::Group(Group::Items { data }) => {
                    items.extend(data.into_iter().flatten().filter_map(Entry::into_item));
                }
                ResultRow::Group(Group::Ignored) => {}
            }
        }
        SearchPage {
            items,
            has_next: self
                .num_pages
                .map_or_else(|| self.next.is_some_and(|next| next > page), |last| page < last),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResultRow {
    Group(Group),
    Item(Entry),
}

#[derive(Deserialize)]
#[serde(tag = "result_type")]
enum Group {
    #[serde(
        rename = "video",
        alias = "media_bangumi",
        alias = "media_ft",
        alias = "live_room",
        alias = "live",
        alias = "bili_user",
        alias = "article"
    )]
    Items { data: Option<Vec<Entry>> },
    #[serde(other)]
    Ignored,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Entry {
    #[serde(rename = "video")]
    Video {
        bvid: Option<String>,
        title: Option<String>,
        author: Option<String>,
        duration: Option<String>,
        play: Option<u64>,
        pubdate: Option<i64>,
        pic: Option<String>,
        mid: Option<u64>,
    },
    #[serde(rename = "media_bangumi")]
    Anime(SeasonEntry),
    #[serde(rename = "media_ft")]
    Film(SeasonEntry),
    #[serde(rename = "live_room")]
    Live {
        roomid: Option<u64>,
        title: Option<String>,
        uname: Option<String>,
        cate_name: Option<String>,
        cover: Option<String>,
        user_cover: Option<String>,
        pic: Option<String>,
        uid: Option<u64>,
        live_status: Option<i32>,
        online: Option<u64>,
    },
    #[serde(rename = "bili_user")]
    User {
        mid: Option<u64>,
        uname: Option<String>,
        upic: Option<String>,
        fans: Option<u64>,
        videos: Option<u64>,
        usign: Option<String>,
    },
    #[serde(rename = "article")]
    Article {
        id: Option<u64>,
        title: Option<String>,
        author: Option<String>,
        category_name: Option<String>,
        image_urls: Option<Vec<String>>,
        mid: Option<u64>,
    },
    #[serde(other)]
    Ignored,
}

#[derive(Deserialize)]
struct SeasonEntry {
    season_id: Option<u64>,
    title: Option<String>,
    season_type_name: Option<String>,
    index_show: Option<String>,
    desc: Option<String>,
    media_score: Option<MediaScore>,
    pubtime: Option<i64>,
    fix_pubtime_str: Option<String>,
    cover: Option<String>,
}

#[derive(Deserialize)]
struct MediaScore {
    score: Option<f64>,
}

impl SeasonEntry {
    fn into_item(self, category: BrowseKind) -> Option<SearchItem> {
        let season_id = NonZeroU64::new(self.season_id?)?;
        let episodes = self.index_show.as_deref().and_then(nonempty);
        let year = self.year().filter(|_| {
            episodes
                .as_deref()
                .and_then(|label| label.get(..10))
                .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
                .is_none()
        });
        Some(SearchItem {
            target: LinkTarget::parse(&format!("https://www.bilibili.com/bangumi/play/ss{season_id}"))?,
            title: nonempty(self.title.as_deref()?)?,
            kind: SearchKind::Season(SearchSeason {
                category,
                kind: self.season_type_name.as_deref().and_then(nonempty),
                episodes,
                synopsis: self.desc.as_deref().and_then(nonempty),
                score: self
                    .media_score
                    .as_ref()
                    .and_then(|rating| rating.score)
                    .filter(|&score| score > 0. && score <= 10.),
                year,
            }),
            cover: self.cover.as_deref().and_then(search_original_image),
            uid: None,
        })
    }

    fn year(&self) -> Option<i32> {
        self.fix_pubtime_str
            .as_deref()
            .and_then(|date| date.trim().get(..4))
            .and_then(|year| year.parse::<i32>().ok())
            .filter(|year| (1000..=9999).contains(year))
            .or_else(|| {
                let time = self.pubtime.filter(|&time| time > 0)?;
                let china = FixedOffset::east_opt(8 * 3600)?;
                Some(DateTime::from_timestamp(time, 0)?.with_timezone(&china).year())
            })
    }
}

impl Entry {
    fn into_item(self) -> Option<SearchItem> {
        let (target, title, kind, cover, uid) = match self {
            Self::Video {
                bvid,
                title,
                author,
                duration,
                play,
                pubdate,
                pic,
                mid,
            } => (
                LinkTarget::Video(VideoLink {
                    id: VideoId::Bv(Bvid::parse(bvid.as_deref()?)?),
                    part: None,
                    start: None,
                }),
                title,
                SearchKind::Video(SearchVideo {
                    author: author.as_deref().and_then(nonempty),
                    duration: duration.as_deref().and_then(search_duration),
                    views: play,
                    published: pubdate
                        .filter(|&timestamp| timestamp > 0)
                        .and_then(|timestamp| DateTime::from_timestamp(timestamp, 0)),
                }),
                pic.as_deref().and_then(search_cover),
                mid.and_then(NonZeroU64::new),
            ),
            Self::Anime(season) => return season.into_item(BrowseKind::Anime),
            Self::Film(season) => return season.into_item(BrowseKind::Film),
            Self::Live {
                roomid,
                title,
                uname,
                cate_name,
                cover,
                user_cover,
                pic,
                uid,
                live_status,
                online,
            } => {
                let room = NonZeroU64::new(roomid?)?;
                (
                    LinkTarget::parse(&format!("https://live.bilibili.com/{room}"))?,
                    title,
                    SearchKind::Live(SearchLive {
                        room,
                        is_live: match live_status {
                            Some(1) => Some(true),
                            Some(0 | 2) => Some(false),
                            _ => None,
                        },
                        viewers: online,
                        author: uname.as_deref().and_then(nonempty),
                        category: cate_name.as_deref().and_then(nonempty),
                    }),
                    [cover, user_cover, pic]
                        .iter()
                        .flatten()
                        .find_map(|url| search_cover(url)),
                    uid.and_then(NonZeroU64::new),
                )
            }
            Self::User { mid, uname, upic, fans, videos, usign } => {
                let uid = NonZeroU64::new(mid?)?;
                (
                    LinkTarget::Page(LinkTarget::user_home(uid)),
                    uname,
                    SearchKind::User(SearchUser {
                        followers: fans,
                        videos,
                        bio: usign.as_deref().and_then(nonempty),
                    }),
                    upic.as_deref().and_then(search_original_image),
                    Some(uid),
                )
            }
            Self::Article { id, title, author, category_name, image_urls, mid } => (
                LinkTarget::Page(ArticleSource::Read(NonZeroU64::new(id?)?).url()),
                title,
                SearchKind::Article {
                    subtitle: [author, category_name]
                        .iter()
                        .flatten()
                        .filter_map(|text| nonempty(text))
                        .collect::<Vec<_>>()
                        .join(" · "),
                },
                image_urls.into_iter().flatten().find_map(|url| search_cover(&url)),
                mid.and_then(NonZeroU64::new),
            ),
            Self::Ignored => return None,
        };
        Some(SearchItem {
            target,
            title: nonempty(title.as_deref()?)?,
            kind,
            cover,
            uid,
        })
    }
}

fn search_duration(value: &str) -> Option<Duration> {
    fn number(part: &str) -> Option<u64> {
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    }

    let (minutes, seconds) = value.trim().rsplit_once(':')?;
    let seconds = number(seconds)?;
    if seconds >= 60 {
        return None;
    }
    let minutes = match minutes.split_once(':') {
        Some((hours, minutes)) => {
            let minutes = number(minutes)?;
            if minutes >= 60 {
                return None;
            }
            number(hours)?.checked_mul(60)?.checked_add(minutes)?
        }
        None => number(minutes)?,
    };
    Some(Duration::from_secs(minutes.checked_mul(60)?.checked_add(seconds)?))
}

fn search_cover(url: &str) -> Option<String> {
    checked_search_image(cover_url(url)?)
}

fn search_original_image(url: &str) -> Option<String> {
    checked_search_image(original_image_url(url)?)
}

fn checked_search_image(url: Url) -> Option<String> {
    (url.port().is_none() && bili_image_host(&url)).then(|| url.into())
}

#[derive(Default, Deserialize)]
struct SuggestData {
    result: Option<SuggestResult>,
}

#[derive(Deserialize)]
struct SuggestResult {
    tag: Option<Vec<Suggestion>>,
}

#[derive(Deserialize)]
struct Suggestion {
    value: Option<String>,
    term: Option<String>,
}

#[derive(Default, Deserialize)]
struct Words {
    top_list: Option<Vec<Keyword>>,
    list: Option<Vec<Keyword>>,
}

#[derive(Deserialize)]
struct Keyword {
    keyword: Option<String>,
}

#[derive(Deserialize)]
struct DefaultWord {
    show: Option<String>,
    word: Option<String>,
    uri: Option<String>,
}

impl DefaultWord {
    fn into_candidate(self) -> Option<SearchDefault> {
        let word = self.word.as_deref().and_then(nonempty);
        let label = self.show.as_deref().and_then(nonempty).or_else(|| word.clone())?;
        let action = self
            .uri
            .as_deref()
            .map(str::trim)
            .and_then(|uri| LinkTarget::parse_app_url(uri).or_else(|| LinkTarget::from_web(uri)))
            .map(SearchDefaultAction::Open)
            .unwrap_or_else(|| SearchDefaultAction::Search(word.unwrap_or_else(|| label.clone())));
        Some(SearchDefault { label, action })
    }
}

fn words(entries: impl Iterator<Item = Keyword>) -> Vec<String> {
    let mut words = Vec::new();
    for word in entries.filter_map(|entry| nonempty(entry.keyword.as_deref()?)) {
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words
}

pub(super) fn nonempty(text: &str) -> Option<String> {
    let mut output = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(index) = remaining.find(['<', '&']) {
        output.push_str(&remaining[..index]);
        remaining = &remaining[index..];
        if let Some(rest) = [
            "<em class=\"keyword\">",
            "<em class=\"suggest_high_light\">",
            "<em>",
            "</em>",
        ]
        .into_iter()
        .find_map(|tag| remaining.strip_prefix(tag))
        {
            remaining = rest;
        } else if remaining.starts_with('&')
            && let Some(end) = remaining.bytes().take(16).position(|byte| byte == b';')
            && let Some(character) = entity(&remaining[1..end])
        {
            output.push(character);
            remaining = &remaining[end + 1..];
        } else {
            output.push(char::from(remaining.as_bytes()[0]));
            remaining = &remaining[1..];
        }
    }
    output.push_str(remaining);
    let text = output.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        name => {
            let number = name.strip_prefix('#')?;
            let code = if let Some(hex) = number.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                number.parse().ok()?
            };
            char::from_u32(code)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_results_keep_metadata_separate_from_display_text() {
        let entry: Entry = serde_json::from_str(
            r#"{"type":"video","bvid":"BV1xx411c7mD","title":"<em>杜比</em>","author":"影迷","duration":"48:4","play":84000,"pubdate":1754006400}"#,
        )
        .unwrap();
        let item = entry.into_item().unwrap();
        let video = item.video().unwrap();
        assert_eq!(item.title, "杜比");
        assert_eq!(video.author.as_deref(), Some("影迷"));
        assert_eq!(video.duration, Some(Duration::from_secs(2884)));
        assert_eq!(video.views, Some(84000));
        assert_eq!(video.published.unwrap().timestamp(), 1754006400);
    }

    #[test]
    fn grouped_results_keep_each_category_and_its_metadata() {
        let input = r#"{
            "code": 0,
            "data": {
                "numPages": 3,
                "result": [
                    {"result_type":"bili_user","data":[
                        {"type":"bili_user","mid":42,"uname":"<em>作者</em>","upic":"//i0.hdslb.com/avatar.jpg@640w_360h_1c.webp","fans":12,"videos":0,"usign":" 动画 &amp; 游戏 "}
                    ]},
                    {"result_type":"media_bangumi","data":[
                        {"type":"media_bangumi","season_id":43,"title":"番剧","cover":"//i0.hdslb.com/poster.jpg","season_type_name":"番剧","index_show":"全 13 话","media_score":{"score":9.8},"pubtime":1578240000}
                    ]},
                    {"result_type":"live","data":[
                        {"type":"live_room","roomid":44,"title":"直播","user_cover":"//i0.hdslb.com/room.jpg","uid":42,"live_status":1,"online":123,"uname":"作者","cate_name":"动画"}
                    ]},
                    {"result_type":"unsupported","data":[{"type":"not_supported"}]}
                ]
            }
        }"#;
        let page = decode::<Results>(serde_json::from_str(input).unwrap())
            .unwrap()
            .unwrap()
            .into_page(2);
        assert!(page.has_next);
        let [user, season, live] = page.items.as_slice() else {
            panic!("expected user, season, and live results");
        };
        let SearchKind::User(user_metadata) = &user.kind else {
            panic!("expected a user result");
        };
        assert_eq!(user.title, "作者");
        assert_eq!(user.cover.as_deref(), Some("https://i0.hdslb.com/avatar.jpg"));
        assert_eq!(user.uid, NonZeroU64::new(42));
        assert_eq!(user_metadata.followers, Some(12));
        assert_eq!(user_metadata.videos, Some(0));
        assert_eq!(user_metadata.bio.as_deref(), Some("动画 & 游戏"));
        assert!(user.video().is_none());

        let SearchKind::Season(season_metadata) = &season.kind else {
            panic!("expected a season result");
        };
        assert_eq!(season_metadata.category, BrowseKind::Anime);
        assert_eq!(season_metadata.kind.as_deref(), Some("番剧"));
        assert_eq!(season_metadata.episodes.as_deref(), Some("全 13 话"));
        assert_eq!(season_metadata.score, Some(9.8));
        assert_eq!(season_metadata.year, Some(2020));
        assert_eq!(season.cover.as_deref(), Some("https://i0.hdslb.com/poster.jpg"));

        let SearchKind::Live(live_metadata) = &live.kind else {
            panic!("expected a live result");
        };
        assert_eq!(live_metadata.room.get(), 44);
        assert_eq!(live_metadata.is_live, Some(true));
        assert_eq!(live_metadata.viewers, Some(123));
        assert_eq!(live_metadata.author.as_deref(), Some("作者"));
        assert_eq!(live_metadata.category.as_deref(), Some("动画"));
        assert_eq!(live.cover.as_deref(), Some("https://i0.hdslb.com/room.jpg@640w_360h_1c.webp"));
    }

    #[test]
    fn a_full_release_date_already_supplies_the_display_year() {
        let film = serde_json::from_str::<Entry>(
            r#"{"type":"media_ft","season_id":46,"title":"电影","index_show":"2025-04-18上映","fix_pubtime_str":"2025年","desc":" 海边 &amp; 小镇 "}"#,
        )
        .unwrap()
        .into_item()
        .unwrap();
        let SearchKind::Season(film) = film.kind else {
            panic!("expected a film");
        };
        assert_eq!(film.episodes.as_deref(), Some("2025-04-18上映"));
        assert_eq!(film.synopsis.as_deref(), Some("海边 & 小镇"));
        assert_eq!(film.year, None);
    }

    #[test]
    fn ungrouped_results_keep_missing_metadata_and_offline_status_distinct() {
        let input = r#"{"result":[
            {"type":"media_ft","season_id":46,"title":"电影","media_score":null,"pubtime":1578240000,"fix_pubtime_str":"1998年"},
            {"type":"live_room","roomid":47,"title":"休息中","live_status":0,"online":0},
            {"type":"live_room","roomid":48,"title":"主播"},
            {"type":"article","id":49,"title":"专栏","author":" 作者 ","category_name":"动画"}
        ],"next":2}"#;
        let page = serde_json::from_str::<Results>(input).unwrap().into_page(2);
        assert!(!page.has_next);
        let [film, offline, unknown, article] = page.items.as_slice() else {
            panic!("expected film, two rooms, and article results");
        };
        let SearchKind::Season(film) = &film.kind else {
            panic!("expected a season result");
        };
        assert_eq!(film.category, BrowseKind::Film);
        assert_eq!(film.kind, None);
        assert_eq!(film.episodes, None);
        assert_eq!(film.score, None);
        assert_eq!(film.year, Some(1998));

        let SearchKind::Live(offline) = &offline.kind else {
            panic!("expected a live result");
        };
        assert_eq!(offline.is_live, Some(false));
        assert_eq!(offline.viewers, Some(0));

        let SearchKind::Live(unknown) = &unknown.kind else {
            panic!("expected a live result");
        };
        assert_eq!(unknown.is_live, None);
        assert_eq!(unknown.viewers, None);

        let SearchKind::Article { subtitle } = &article.kind else {
            panic!("expected an article result");
        };
        assert_eq!(subtitle, "作者 · 动画");
    }

    #[test]
    fn search_duration_accepts_long_minutes_and_rejects_invalid_parts() {
        for (value, seconds) in [("04:20", 260), ("68:29", 4109), ("1:08:29", 4109)] {
            assert_eq!(search_duration(value), Some(Duration::from_secs(seconds)));
        }
        for value in ["", "10", "48:60", "1:68:29", "1:+3", "18446744073709551615:01"] {
            assert_eq!(search_duration(value), None);
        }
    }

    fn default_candidate(input: &str) -> Option<SearchDefault> {
        decode::<DefaultWord>(serde_json::from_str(input).unwrap())
            .unwrap()
            .and_then(DefaultWord::into_candidate)
    }

    #[test]
    fn default_word_keeps_display_label_and_search_query_separate() {
        assert_eq!(
            default_candidate(r#"{"code":0,"data":{"show":"动画，点击搜索","word":"动画"}}"#),
            Some(SearchDefault {
                label: "动画，点击搜索".into(),
                action: SearchDefaultAction::Search("动画".into()),
            })
        );
        assert_eq!(
            default_candidate(r#"{"code":0,"data":{"show":" ","word":" 动画 "}}"#),
            Some(SearchDefault {
                label: "动画".into(),
                action: SearchDefaultAction::Search("动画".into()),
            })
        );
        assert_eq!(default_candidate(r#"{"code":0,"data":{}}"#), None);
        assert_eq!(default_candidate(r#"{"code":0,"data":null}"#), None);
    }

    #[test]
    fn default_word_opens_recognized_links_and_falls_back_to_search() {
        assert_eq!(
            default_candidate(
                r#"{"code":0,"data":{"show":"打开视频","word":"动画","uri":"bilibili://video/203069764"}}"#,
            ),
            Some(SearchDefault {
                label: "打开视频".into(),
                action: SearchDefaultAction::Open(LinkTarget::Video(VideoLink {
                    id: VideoId::Av(NonZeroU64::new(203069764).unwrap()),
                    part: None,
                    start: None,
                })),
            })
        );
        assert_eq!(
            default_candidate(
                r#"{"code":0,"data":{"show":"打开主页","uri":"https://space.bilibili.com/42"}}"#,
            ),
            Some(SearchDefault {
                label: "打开主页".into(),
                action: SearchDefaultAction::Open(LinkTarget::Page(LinkTarget::user_home(
                    NonZeroU64::new(42).unwrap(),
                ))),
            })
        );
        assert_eq!(
            default_candidate(
                r#"{"code":0,"data":{"show":"动画，点击搜索","word":"动画","uri":"https://bilibili.example/video/av42"}}"#,
            ),
            Some(SearchDefault {
                label: "动画，点击搜索".into(),
                action: SearchDefaultAction::Search("动画".into()),
            })
        );
        assert_eq!(
            default_candidate(r#"{"code":0,"data":{"show":"动画","uri":"bilibili://search/动画"}}"#,),
            Some(SearchDefault {
                label: "动画".into(),
                action: SearchDefaultAction::Search("动画".into()),
            })
        );
    }

    #[test]
    fn empty_results_and_malformed_or_rejected_responses_are_distinct() {
        let decode_results = |input| decode::<Results>(serde_json::from_str(input).unwrap());
        let page = decode_results(r#"{"code":0,"data":{"result":[],"numPages":2,"next":1}}"#)
            .unwrap()
            .unwrap()
            .into_page(1);
        assert!(page.items.is_empty());
        assert!(page.has_next);
        assert!(decode_results(r#"{"code":0,"data":null}"#).unwrap().is_none());

        let malformed = decode_results(r#"{"code":0,"data":{"result":{}}}"#).err().unwrap();
        assert!(matches!(RequestError::from(malformed), RequestError::InvalidResponse(_)));
        for input in [r#"{"code":-412,"data":null}"#, r#"{"code":0,"data":{"v_voucher":{}}}"#] {
            let rejected = decode_results(input).err().unwrap();
            let error = RequestError::from(rejected);
            assert!(matches!(error, RequestError::Retryable(_)));
            assert_eq!(error.to_string(), "哔哩哔哩搜索触发了风控，请稍后重试。");
        }
    }
}
