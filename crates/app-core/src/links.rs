use crate::{RequestError, SITE, space::content::CollectionId};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    fmt,
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};
use url::Url;

pub const SHORT_LINK_HOSTS: [&str; 5] = ["b23.tv", "bili22.cn", "bili23.cn", "bili33.cn", "bili2233.cn"];
pub const SHOP_SHORT_LINK_PREFIX: &str = "b23.tv/mall-";

pub(crate) const ALBUM_HOST: &str = "t.bilibili.com";

#[derive(Clone, Copy)]
pub(crate) enum PageOrigin {
    Web,
    Album,
    Space,
}

impl PageOrigin {
    pub(crate) fn with_path(self, path: &str) -> Url {
        #[expect(clippy::expect_used, reason = "all origins are fixed, valid HTTPS URLs")]
        let mut url = match self {
            Self::Web => Url::parse(SITE),
            Self::Album => Url::parse(&format!("https://{ALBUM_HOST}")),
            Self::Space => Url::parse("https://space.bilibili.com"),
        }
        .expect("Bilibili page origin");
        url.set_path(path);
        url
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Bvid(String);

impl Bvid {
    pub fn from_aid(aid: NonZeroU64) -> Option<Self> {
        const LIMIT: u64 = 1 << 51;
        const ALPHABET: &[u8] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";
        let aid = aid.get();
        if aid >= LIMIT {
            return None;
        }
        let base = ALPHABET.len() as u64;
        let mut encoded = (LIMIT | aid) ^ 23_442_827_791_579;
        let mut bytes = *b"BV1000000000";
        for digit in bytes[3..].iter_mut().rev() {
            *digit = ALPHABET[(encoded % base) as usize];
            encoded /= base;
        }
        bytes.swap(3, 9);
        bytes.swap(4, 7);
        String::from_utf8(bytes.to_vec()).ok().map(Self)
    }

    pub fn parse(input: &str) -> Option<Self> {
        let (prefix, suffix) = input.split_at_checked(2)?;
        if !prefix.eq_ignore_ascii_case("BV")
            || suffix.len() != 10
            || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return None;
        }

        Some(Self(format!("BV{suffix}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Bvid {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or("invalid Bilibili BV ID")
    }
}

impl fmt::Display for Bvid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoId {
    Bv(Bvid),
    Av(NonZeroU64),
}

impl VideoId {
    pub fn bvid(&self) -> Option<Cow<'_, Bvid>> {
        match self {
            Self::Bv(bvid) => Some(Cow::Borrowed(bvid)),
            Self::Av(aid) => Bvid::from_aid(*aid).map(Cow::Owned),
        }
    }

    fn parse(input: &str) -> Option<Self> {
        if let Some(bvid) = Bvid::parse(input) {
            return Some(Self::Bv(bvid));
        }

        let (prefix, digits) = input.split_at_checked(2)?;
        if !prefix.eq_ignore_ascii_case("av") || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }

        digits.parse().ok().map(Self::Av)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VideoLink {
    pub id: VideoId,
    pub part: Option<NonZeroU32>,
    pub start: Option<Duration>,
}

impl VideoLink {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if let Some(id) = VideoId::parse(input) {
            return Some(Self { id, part: None, start: None });
        }

        let (url, path) = web_url(input)?;
        if !is_main_host(url.host_str()?) {
            return None;
        }
        Self::from_url(&url, page_path(path))
    }

    fn from_url(url: &Url, path: &str) -> Option<Self> {
        let id = VideoId::parse(path.strip_prefix("video/")?)?;
        Some(Self::with_address(id, url))
    }

    fn with_address(id: VideoId, url: &Url) -> Self {
        let part = url
            .query_pairs()
            .find_map(|(name, value)| (name == "p").then(|| value.parse().ok()).flatten());
        Self { id, part, start: Self::playback_offset(url) }
    }

    pub fn playback_offset(url: &Url) -> Option<Duration> {
        let mut seconds = None;
        let mut milliseconds = None;
        for (name, value) in url.query_pairs() {
            match name.as_ref() {
                "t" => seconds = seconds.or_else(|| parse_seconds(&value)),
                "start_progress" => milliseconds = milliseconds.or_else(|| value.parse().ok()),
                _ => {}
            }
        }
        milliseconds.map(Duration::from_millis).or(seconds)
    }

    pub fn to_url(&self) -> Url {
        let path = match &self.id {
            VideoId::Bv(bvid) => format!("video/{bvid}"),
            VideoId::Av(aid) => format!("video/av{aid}"),
        };
        let mut url = PageOrigin::Web.with_path(&path);

        if self.part.is_some() || self.start.is_some() {
            let mut query = url.query_pairs_mut();
            if let Some(part) = self.part {
                query.append_pair("p", &part.to_string());
            }
            if let Some(start) = self.start {
                let mut time = start.as_secs().to_string();
                if start.subsec_nanos() != 0 {
                    let fraction = format!("{:09}", start.subsec_nanos());
                    time.push('.');
                    time.push_str(fraction.trim_end_matches('0'));
                }
                query.append_pair("t", &time);
            }
        }

        url
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
    Video(VideoLink),
    VideoComment(VideoLink, CommentAnchor),
    Page(Url),
    Short(Url),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageLink {
    Topic(NonZeroU64),
    SpaceCollection { uid: NonZeroU64, id: CollectionId },
    WatchLater,
    History,
    Search(String),
}

impl PageLink {
    pub fn from_url(url: &Url) -> Option<Self> {
        let (host, path) = web_page(url)?;
        let path = path.strip_suffix('/').unwrap_or(path);
        match (host, path) {
            ("space.bilibili.com", path) => {
                let (uid, path) = path.split_once('/')?;
                let uid = number(uid)?;
                let id = match path {
                    "channel/collectiondetail" => {
                        CollectionId::Season(number(&query_param(url, "sid")?)?)
                    }
                    "channel/seriesdetail" => CollectionId::Series(number(&query_param(url, "sid")?)?),
                    _ => {
                        let id = number(path.strip_prefix("lists/")?)?;
                        match query_param(url, "type")?.as_ref() {
                            "season" => CollectionId::Season(id),
                            "series" => CollectionId::Series(id),
                            _ => return None,
                        }
                    }
                };
                Some(Self::SpaceCollection { uid, id })
            }
            ("search.bilibili.com", "all" | "zh-Hans/all") => {
                let keyword = query_param(url, "keyword")?;
                (!keyword.trim().is_empty()).then(|| Self::Search(keyword.into_owned()))
            }
            (host, path) if is_main_host(host) => match path {
                "v/topic/detail" => number(&query_param(url, "topic_id")?).map(Self::Topic),
                "watchlater" | "watchlater/list" | "list/watchlater"
                    if matches!(url.fragment(), None | Some("" | "/list"))
                        && !has_video_locator(url) =>
                {
                    Some(Self::WatchLater)
                }
                "account/history" => Some(Self::History),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FavoriteFolderLink(pub NonZeroU64);

impl FavoriteFolderLink {
    const PATH: &str = "medialist/detail/ml";

    pub fn from_url(url: &Url) -> Option<Self> {
        let (host, path) = web_page(url)?;
        if is_main_host(host) {
            let path = page_path(path);
            let id = match path.strip_prefix(Self::PATH) {
                Some(id) => id,
                None if !has_video_locator(url) => path.strip_prefix("list/ml")?,
                None => return None,
            };
            return number(id).map(Self);
        }
        if host != "space.bilibili.com" {
            return None;
        }
        let path = path.strip_suffix('/').unwrap_or(path);
        let (uid, "favlist") = path.split_once('/')? else {
            return None;
        };
        number(uid)?;
        if url.query_pairs().any(|(name, value)| match name.as_ref() {
            "ftype" => value != "create",
            "ctype" => true,
            _ => false,
        }) {
            return None;
        }
        number(&query_param(url, "fid")?).map(Self)
    }

    pub fn to_url(self) -> Url {
        PageOrigin::Web.with_path(&format!("{}{id}", Self::PATH, id = self.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpaceLink {
    pub uid: NonZeroU64,
    pub section: SpaceSection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SpaceSection {
    Home,
    Dynamics,
    Videos,
    Collections,
    Articles,
    Favorites,
    Bangumi,
    Courses,
}

impl SpaceLink {
    pub fn home(uid: NonZeroU64) -> Self {
        Self { uid, section: SpaceSection::Home }
    }

    pub fn from_url(url: &Url) -> Option<Self> {
        if url.scheme() != "https"
            || url.host_str()? != "space.bilibili.com"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return None;
        }
        let path = url.path().strip_prefix('/')?;
        Self::from_path(path.strip_suffix('/').unwrap_or(path))
    }

    fn from_path(path: &str) -> Option<Self> {
        let Some((uid, page)) = path.split_once('/') else {
            return Some(Self::home(number(path)?));
        };
        let section = match page {
            "dynamic" => SpaceSection::Dynamics,
            "video" => SpaceSection::Videos,
            "lists" => SpaceSection::Collections,
            "article" => SpaceSection::Articles,
            "favlist" => SpaceSection::Favorites,
            "bangumi" => SpaceSection::Bangumi,
            "cheese" => SpaceSection::Courses,
            _ => return None,
        };
        Some(Self { uid: number(uid)?, section })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchor {
    pub id: NonZeroU64,
    pub root: Option<NonZeroU64>,
}

impl CommentAnchor {
    pub fn parse(url: &Url) -> Option<Self> {
        let mut root = None;
        let mut secondary = None;
        for (name, value) in url.query_pairs() {
            match name.as_ref() {
                "comment_root_id" => root = root.or_else(|| number(&value)),
                "comment_secondary_id" => secondary = secondary.or_else(|| number(&value)),
                _ => {}
            }
        }
        let id = secondary.or(root).or_else(|| {
            url.fragment()
                .and_then(|fragment| fragment.strip_prefix("reply"))
                .and_then(number)
        })?;
        Some(Self { id, root })
    }

    pub fn url(self, source: &Url) -> Url {
        let mut url = source.clone();
        let query = url
            .query_pairs()
            .filter(|(name, _)| {
                !matches!(name.as_ref(), "comment_on" | "comment_root_id" | "comment_secondary_id")
            })
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        url.set_query(None);
        url.set_fragment(None);
        url.query_pairs_mut()
            .extend_pairs(query)
            .append_pair("comment_on", "1")
            .append_pair("comment_root_id", &self.root.unwrap_or(self.id).to_string());
        if self.root.is_some_and(|root| root != self.id) {
            url.query_pairs_mut()
                .append_pair("comment_secondary_id", &self.id.to_string());
        }
        url
    }
}

impl LinkTarget {
    pub fn comment_anchor(&self) -> Option<CommentAnchor> {
        match self {
            Self::VideoComment(_, anchor) => Some(*anchor),
            Self::Page(url)
                if crate::comments::Source::from_url(url).is_some()
                    || crate::article::ArticleSource::from_url(url).is_some() =>
            {
                CommentAnchor::parse(url)
            }
            _ => None,
        }
    }

    pub fn parse_app_url(input: &str) -> Option<Self> {
        let (scheme, _) = input.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("bilibili")
            || input.bytes().any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return None;
        }
        Self::from_address(input)
    }

    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        Self::from_address(input)
            .or_else(|| VideoLink::parse(input).map(Self::Video))
            .or_else(|| {
                let (prefix, digits) = input.split_at_checked(2)?;
                if !prefix.eq_ignore_ascii_case("cv") {
                    return None;
                }
                let id = number(digits)?;
                Some(Self::Page(super::article::ArticleSource::Read(id).url()))
            })
            .or_else(|| {
                input
                    .split(|ch: char| ch.is_whitespace() || matches!(ch, '】' | '》' | '：' | '<' | '>'))
                    .find_map(|word| {
                        let word =
                            word.trim_matches(['(', ')', '[', ']', '"', '\'', ',', '。', '，', '！']);
                        Self::from_address(word)
                    })
            })
    }

    pub fn user_home(uid: NonZeroU64) -> Url {
        PageOrigin::Space.with_path(&uid.to_string())
    }

    fn from_address(input: &str) -> Option<Self> {
        let Some((scheme, address)) = input.split_once("://") else {
            return Self::from_web(input);
        };
        if !scheme.eq_ignore_ascii_case("bilibili") {
            return Self::from_web(input);
        }

        let (route, suffix) = address.split_at(address.find(['?', '#']).unwrap_or(address.len()));
        let segments: Vec<_> = route.strip_suffix('/').unwrap_or(route).split('/').collect();
        let web = match segments.as_slice() {
            ["comment", "detail" | "msg_fold", kind, oid, root, ..] => {
                return Self::from_app_comment(input, number(kind)?, number(oid)?, number(root)?);
            }
            ["video", id] if number(id).is_some() => format!("www.bilibili.com/video/av{id}"),
            ["video", id] => format!("www.bilibili.com/video/{id}"),
            ["live", id] => format!("live.bilibili.com/{id}"),
            ["search"] => "search.bilibili.com/all".into(),
            ["space", id] => format!("space.bilibili.com/{id}"),
            ["medialist", "detail", id] => {
                let url = FavoriteFolderLink(number(id)?).to_url();
                return Self::from_web(&format!("{url}{suffix}"));
            }
            ["article", id] if number(id).is_some() => format!("www.bilibili.com/read/cv{id}"),
            ["article", id] if prefixed_number(id, &["cv"]) => {
                format!("www.bilibili.com/read/{id}")
            }
            ["opus", id] => format!("www.bilibili.com/opus/{id}"),
            ["following", "detail", id] if number(id).is_some() => {
                format!("www.bilibili.com/opus/{id}")
            }
            ["following", "detail", id] if prefixed_number(id, &["cv"]) => {
                format!("www.bilibili.com/read/{id}")
            }
            ["bangumi" | "pgc", "season", id] => format!("www.bilibili.com/bangumi/play/ss{id}"),
            ["pgc", "season", "ep", id] => format!("www.bilibili.com/bangumi/play/ep{id}"),
            ["cheese", "season", id] => format!("www.bilibili.com/cheese/play/ss{id}"),
            _ => return None,
        };
        Self::from_web(&format!("https://{web}{suffix}"))
    }

    fn from_app_comment(
        address: &str,
        kind: NonZeroU64,
        oid: NonZeroU64,
        root: NonZeroU64,
    ) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        let id = url.query_pairs().find_map(
            |(key, value)| {
                if key == "anchor" { number(&value) } else { None }
            },
        );
        let anchor = CommentAnchor { id: id.unwrap_or(root), root: Some(root) };
        if matches!(kind.get(), 11 | 12 | 16) {
            let target = url.query_pairs().find_map(|(key, value)| {
                if key != "enterUri"
                    || value
                        .split_once("://")
                        .is_some_and(|(_, path)| path.starts_with("comment/"))
                {
                    return None;
                }
                if let Some(Self::Page(target)) = Self::from_address(&value)
                    && matches!(
                        super::comments::Source::from_url(&target),
                        Some(super::comments::Source::Dynamic(_) | super::comments::Source::Article(_))
                    )
                {
                    return Some(target);
                }
                None
            });
            if let Some(target) = target {
                return Self::from_web(anchor.url(&target).as_str());
            }
            if kind.get() == 11 {
                return None;
            }
        }
        Self::from_comment_subject(kind, oid, anchor)
    }

    pub fn from_web(input: &str) -> Option<Self> {
        let (mut url, raw_path) = web_url(input)?;
        let path = raw_path.strip_suffix('/').unwrap_or(raw_path);
        let host = url.host_str()?;
        let video = match host {
            "b23.tv" => VideoId::parse(path).map(|id| VideoLink::with_address(id, &url)),
            host if is_main_host(host) => VideoLink::from_url(&url, page_path(raw_path)),
            _ => None,
        };
        if let Some(video) = video {
            return Some(match CommentAnchor::parse(&url) {
                Some(anchor) => Self::VideoComment(video, anchor),
                None => Self::Video(video),
            });
        }

        let path = match host {
            host if is_main_host(host) => page_path(raw_path),
            _ => path,
        };
        if is_main_host(host) && path == "comment/sub" {
            return Self::from_comment_page(&url);
        }
        let segments: Vec<_> = path.split('/').collect();
        let short = match (host, segments.as_slice()) {
            (host, [code])
                if SHORT_LINK_HOSTS.contains(&host)
                    && !code.is_empty()
                    && code.len() <= 64
                    && code
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) =>
            {
                true
            }
            ("space.bilibili.com", _) if SpaceLink::from_path(path).is_some() => false,
            ("live.bilibili.com" | "t.bilibili.com", [id]) if number(id).is_some() => false,
            ("live.bilibili.com", ["blanc", id]) if number(id).is_some() => false,
            (_, _) if super::pgc::SeasonLink::from_url(&url).is_some() => false,
            (_, _)
                if url.path().strip_prefix('/') == Some(raw_path)
                    && (PageLink::from_url(&url).is_some()
                        || FavoriteFolderLink::from_url(&url).is_some()) =>
            {
                false
            }
            (host, ["dynamic", id]) if is_main_host(host) && number(id).is_some() => false,
            (_, _) if super::article::ArticleSource::from_url(&url).is_some() => false,
            _ => return None,
        };
        url.set_scheme("https").ok()?;
        Some(if short { Self::Short(url) } else { Self::Page(url) })
    }

    fn from_comment_page(url: &Url) -> Option<Self> {
        let mut oid = None;
        let mut kind = None;
        let mut root = None;
        let mut id = None;
        for (name, value) in url.query_pairs() {
            let field = match name.as_ref() {
                "oid" => &mut oid,
                "pageType" => &mut kind,
                "root" => &mut root,
                "comment_secondary_id" => &mut id,
                _ => continue,
            };
            *field = field.or_else(|| number(&value));
        }
        let oid = oid?;
        let root = root?;
        let anchor = CommentAnchor { id: id.unwrap_or(root), root: Some(root) };
        Self::from_comment_subject(kind?, oid, anchor)
    }

    fn from_comment_subject(kind: NonZeroU64, oid: NonZeroU64, anchor: CommentAnchor) -> Option<Self> {
        let path = match kind.get() {
            1 => format!("video/av{oid}"),
            12 => format!("read/cv{oid}"),
            11 | 17 => format!("opus/{oid}"),
            _ => return None,
        };
        let target = Url::parse(&format!("{SITE}{path}")).ok()?;
        let target = anchor.url(&target);
        Self::from_web(target.as_str())
    }
}

pub fn web_url(input: &str) -> Option<(Url, &str)> {
    if input
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte == b' ' || byte == b'\\')
    {
        return None;
    }
    let (scheme, address) = if let Some(address) = input.strip_prefix("//") {
        ("https", address)
    } else {
        input
            .split_once("://")
            .filter(|(scheme, _)| !scheme.contains(['/', '?', '#']))
            .unwrap_or(("https", input))
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (authority, path) = address.split_once('/')?;
    if authority.is_empty()
        || !authority
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b':'))
    {
        return None;
    }
    let url = Url::parse(&format!("{scheme}://{address}")).ok()?;
    (url.port().is_none()).then_some((url, path.split(['?', '#']).next()?))
}

pub(crate) fn web_page(url: &Url) -> Option<(&str, &str)> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    Some((url.host_str()?, url.path().strip_prefix('/')?))
}

fn query_param<'a>(url: &'a Url, key: &str) -> Option<Cow<'a, str>> {
    url.query_pairs()
        .find_map(|(name, value)| (name == key).then_some(value))
}

fn has_video_locator(url: &Url) -> bool {
    url.query_pairs().any(|(name, _)| {
        matches!(name.as_ref(), "aid" | "bvid" | "cid" | "oid" | "p" | "t" | "start_progress")
    })
}

pub fn is_main_host(host: &str) -> bool {
    matches!(host, "www.bilibili.com" | "m.bilibili.com" | "bilibili.com")
}

pub fn page_path(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.strip_prefix("mobile/")
        .or_else(|| path.strip_prefix("h5/"))
        .or_else(|| path.strip_prefix("v/"))
        .unwrap_or(path)
}

pub fn number(value: &str) -> Option<NonZeroU64> {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

fn prefixed_number(value: &str, prefixes: &[&str]) -> bool {
    prefixes
        .iter()
        .any(|prefix| value.strip_prefix(prefix).and_then(number).is_some())
}

fn parse_seconds(value: &str) -> Option<Duration> {
    let Some((whole, fraction)) = value.split_once('.') else {
        return Some(Duration::from_secs(value.parse().ok()?));
    };

    if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let mut nanos = 0;
    let mut place = 100_000_000;
    for digit in fraction.bytes().take(9) {
        nanos += u32::from(digit - b'0') * place;
        place /= 10;
    }

    Some(Duration::new(whole.parse().ok()?, nanos))
}

pub enum PreviewBlock {
    Heading(String),
    Paragraph(String),
    Quote(String),
    Image,
}

pub struct WebPreview {
    pub blocks: Vec<PreviewBlock>,
    pub destination: Url,
    pub title: Option<String>,
    pub description: Option<String>,
    pub detail: Option<String>,
    pub cover: Option<Vec<u8>>,
}

pub trait LinkResolver {
    fn web_preview(&self, url: &Url) -> Option<WebPreview>;

    fn resolve_short_link(&self, input: &Url) -> Result<LinkTarget, RequestError>;
}
