use std::{num::NonZeroU64, ops::Range, sync::LazyLock, time::Duration};

use app_core::{
    VideoCard,
    article::ArticleSource,
    comments::Source as CommentSource,
    dynamics::AlbumId,
    links::{
        Bvid, VideoId, CommentAnchor, FavoriteFolderLink, LinkTarget, PageLink, SpaceLink, VideoLink,
    },
    pgc::SeasonLink,
    pgc_browse::FollowResume,
};
use regex::{Match, Regex};
use url::Url;

#[derive(Clone)]
pub enum PlaybackLink {
    Live(NonZeroU64),
    Season(SeasonLink, Option<Duration>),
}

#[derive(Clone, Copy, Default)]
pub enum SeasonOpen {
    #[default]
    Default,
    Resume(FollowResume),
    Episodes,
}

impl PlaybackLink {
    fn from_url(url: &url::Url) -> Option<Self> {
        room_from_url(url).map(Self::Live).or_else(|| {
            SeasonLink::from_url(url).map(|link| Self::Season(link, VideoLink::playback_offset(url)))
        })
    }
}

pub enum NativePageLink {
    Playback(PlaybackLink),
    FavoriteFolder(NonZeroU64),
    Page(PageLink),
    Space(SpaceLink),
    Article(ArticleSource),
    Album(AlbumId),
    Comments(CommentSource),
}

impl NativePageLink {
    pub fn from_url(url: &url::Url) -> Option<Self> {
        if let Some(link) = PlaybackLink::from_url(url) {
            if matches!(link, PlaybackLink::Season(..))
                && CommentAnchor::parse(url).is_some()
                && let Some(source) = CommentSource::from_url(url)
            {
                return Some(Self::Comments(source));
            }
            return Some(Self::Playback(link));
        }
        FavoriteFolderLink::from_url(url)
            .map(|FavoriteFolderLink(id)| Self::FavoriteFolder(id))
            .or_else(|| PageLink::from_url(url).map(Self::Page))
            .or_else(|| SpaceLink::from_url(url).map(Self::Space))
            .or_else(|| ArticleSource::from_url(url).map(Self::Article))
            .or_else(|| AlbumId::from_url(url).map(Self::Album))
            .or_else(|| CommentSource::from_url(url).map(Self::Comments))
    }
}

#[derive(Clone, Copy, Default)]
pub struct LinkPlayback {
    pub play_now: bool,
    pub history_start: Option<Duration>,
}

pub fn room_from_url(url: &url::Url) -> Option<NonZeroU64> {
    if url.host_str()? != "live.bilibili.com" {
        return None;
    }
    let room = url.path().trim_matches('/');
    room.strip_prefix("blanc/").unwrap_or(room).parse().ok()
}

pub fn video_card_preview(
    link: &VideoLink,
    title: &str,
    owner: &str,
    owner_id: Option<NonZeroU64>,
    cover: Option<&str>,
) -> Option<VideoCard> {
    let bvid = match &link.id {
        VideoId::Bv(bvid) => bvid.clone(),
        VideoId::Av(aid) => Bvid::from_aid(*aid)?,
    };
    Some(VideoCard {
        bvid,
        title: title.to_owned(),
        owner: owner.to_owned(),
        owner_id,
        cover: cover.map(str::to_owned),
        duration: None,
        views: None,
    })
}

const LINK_START: &str = r"(?i:[a-z][a-z0-9+.-]*://|(?://)?(?:[a-z0-9-]+\.)+[a-z][a-z0-9-]*/)";
const PROSE_ADDRESS: &str = r"[a-zA-Z0-9%/_~:?#\[\]@!$&'()*+,;=.-]+";

#[expect(
    clippy::expect_used,
    reason = "the prose pattern is a fixed regular expression"
)]
static PROSE_LINKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"{LINK_START}{PROSE_ADDRESS}")).expect("valid prose link pattern")
});

#[expect(
    clippy::expect_used,
    reason = "the video reference pattern is a fixed regular expression"
)]
static PROSE_VIDEO_LINKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"{LINK_START}{PROSE_ADDRESS}|(?i:bv)[a-zA-Z0-9]{{10}}|av[0-9]+"))
        .expect("valid video reference pattern")
});

#[expect(
    clippy::expect_used,
    reason = "the description pattern is a fixed regular expression"
)]
fn description_parts(colon: &str) -> Regex {
    let timecode = format!(r"[0-9]{{1,3}}{colon}(?:[0-5][0-9]{colon})?[0-5][0-9]");
    Regex::new(&format!(r#"{LINK_START}[^\s<>"'，。！？；：、）】》]+|{timecode}"#))
        .expect("valid description link pattern")
}

static DESCRIPTION_PARTS: LazyLock<Regex> = LazyLock::new(|| description_parts(":"));

pub fn danmaku_timecode(text: &str) -> Option<(Range<usize>, u64)> {
    static PARTS: LazyLock<Regex> = LazyLock::new(|| description_parts("[:：]"));
    let mut times = PARTS.find_iter(text).filter_map(|part| {
        let range = part.range();
        if text[..range.start]
            .strip_suffix('：')
            .is_some_and(|before| before.ends_with(|c: char| c.is_ascii_digit()))
            || text[range.end..]
                .strip_prefix('：')
                .is_some_and(|after| after.starts_with(|c: char| c.is_ascii_digit()))
        {
            return None;
        }
        Some((range, seek_seconds(text, part)?))
    });
    let time = times.next()?;
    times.next().is_none().then_some(time)
}

pub fn timecodes(text: &str) -> impl Iterator<Item = (Range<usize>, u64)> {
    DESCRIPTION_PARTS
        .find_iter(text)
        .filter_map(|part| Some((part.range(), seek_seconds(text, part)?)))
}

pub fn parse(input: &str) -> Option<Url> {
    let url = Url::parse(input).ok().or_else(|| {
        LinkTarget::from_web(input)?;
        let address = input.strip_prefix("//").unwrap_or(input);
        Url::parse(&format!("https://{address}")).ok()
    })?;
    match url.scheme() {
        "bilibili" => LinkTarget::parse_app_url(input).map(|_| url),
        _ if crate::browser::can_open(&url) => Some(url),
        _ => None,
    }
}

pub fn in_prose(text: &str) -> impl Iterator<Item = (Range<usize>, Url)> {
    PROSE_LINKS.find_iter(text).filter_map(|part| {
        let (label, url) = matched_link(text, part)?;
        Some((part.start()..part.start() + label.len(), url))
    })
}

pub fn in_prose_with_video_ids(text: &str) -> impl Iterator<Item = (Range<usize>, Url)> {
    PROSE_VIDEO_LINKS.find_iter(text).filter_map(|part| {
        if let Some((label, url)) = matched_link(text, part) {
            return Some((part.start()..part.start() + label.len(), url));
        }
        let id = part.as_str();
        let before = &text[..part.start()];
        let after = &text[part.end()..];
        if id.contains(['/', ':'])
            || before
                .chars()
                .next_back()
                .is_some_and(|ch| ch == '.' || in_identifier(ch))
            || after.starts_with(in_identifier)
            || after
                .strip_prefix('.')
                .is_some_and(|tail| tail.starts_with(in_identifier))
        {
            return None;
        }
        Some((part.range(), VideoLink::parse(id)?.to_url()))
    })
}

fn in_identifier(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '@' | '_' | '-')
}

fn matched_link<'a>(text: &'a str, part: Match<'a>) -> Option<(&'a str, Url)> {
    let label = trim_address(part.as_str());
    if !label.contains("://")
        && text[..part.start()]
            .chars()
            .next_back()
            .is_some_and(|ch| ch == '.' || in_identifier(ch))
    {
        return None;
    }
    Some((label, parse(label)?))
}

fn trim_address(address: &str) -> &str {
    let punctuation = ['.', ',', ';', '!', '?', '}'];
    let address = address.trim_end_matches(punctuation);
    if !address.ends_with([')', ']']) {
        return address;
    }
    let excess = |open, close| {
        address
            .matches(close)
            .count()
            .saturating_sub(address.matches(open).count())
    };
    let mut round = excess('(', ')');
    let mut square = excess('[', ']');
    address.trim_end_matches(|ch| match ch {
        ')' if round > 0 => {
            round -= 1;
            true
        }
        ']' if square > 0 => {
            square -= 1;
            true
        }
        _ => punctuation.contains(&ch),
    })
}

pub fn description_markup(description: &str) -> Option<String> {
    let mut html = String::from("<p>");
    let mut end = 0;
    for part in DESCRIPTION_PARTS.find_iter(description) {
        let (label, href) = if let Some((label, url)) = matched_link(description, part) {
            (label, String::from(url))
        } else if let Some(seconds) = seek_seconds(description, part) {
            (part.as_str(), format!("#time-{seconds}"))
        } else {
            continue;
        };

        html.push_str(&escape(&description[end..part.start()]).replace('\n', "<br>"));
        html.push_str(&format!("<a href=\"{}\">{}</a>", escape(&href), escape(label)));
        end = part.start() + label.len();
    }
    if end == 0 {
        return None;
    }
    html.push_str(&escape(&description[end..]).replace('\n', "<br>"));
    html.push_str("</p>");
    Some(html)
}

fn seek_seconds(text: &str, part: Match<'_>) -> Option<u64> {
    let in_number = |ch: char| ch.is_ascii_digit() || ch == ':';
    if text[..part.start()].chars().next_back().is_some_and(in_number)
        || text[part.end()..].chars().next().is_some_and(in_number)
    {
        return None;
    }
    part.as_str()
        .split([':', '：'])
        .try_fold(0_u64, |seconds, value| Some(seconds * 60 + value.parse::<u64>().ok()?))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::links::SHORT_LINK_HOSTS;

    #[test]
    fn opens_season_comments_only_when_the_link_has_an_anchor() {
        let video = "https://www.bilibili.com/bangumi/play/ep250435";
        let regular = url::Url::parse(video).unwrap();
        let comment = url::Url::parse(&format!("{video}?comment_root_id=123#reply123")).unwrap();
        assert!(matches!(
            NativePageLink::from_url(&regular),
            Some(NativePageLink::Playback(PlaybackLink::Season(..)))
        ));
        assert!(matches!(
            NativePageLink::from_url(&comment),
            Some(NativePageLink::Comments(CommentSource::Episode(id))) if id.get() == 250_435
        ));
    }

    #[test]
    fn recognizes_native_content_and_exact_bare_short_hosts() {
        let app = "bilibili://video/123?p=2&t=37";
        assert_eq!(parse(app).unwrap().as_str(), app);
        for host in SHORT_LINK_HOSTS {
            let text = format!("前文{host}/a-b_1。");
            let [(range, url)] = in_prose(&text).collect::<Vec<_>>().try_into().unwrap();
            assert_eq!(&text[range], format!("{host}/a-b_1"));
            assert_eq!(url.as_str(), format!("https://{host}/a-b_1"));
        }
        let false_links =
            "bilibili://unsupported/123 fakeb23.tv/abc example.b23.tv/abc other://b23.tv/abc";
        assert_eq!(in_prose(false_links).count(), 0);
    }

    #[test]
    fn preserves_balanced_url_delimiters_and_excludes_surrounding_punctuation() {
        let text = "(https://example.org/abc_(v2)). [https://example.org/?id[0]] https://[::1]";
        let labels = in_prose_with_video_ids(text)
            .map(|(range, _)| &text[range])
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "https://example.org/abc_(v2)",
                "https://example.org/?id[0]",
                "https://[::1]"
            ]
        );
    }

    #[test]
    fn ignores_addresses_that_the_browser_will_not_open() {
        assert!(in_prose("https://name@example.org/a").next().is_none());
        assert!(parse("https://name:password@example.org/a").is_none());
    }

    #[test]
    fn detects_standalone_video_ids_without_promoting_embedded_ids() {
        let text = "看BV1gciBYWE8H、av123。AV1 file/av123 av123.mp4 BV1gciBYWE8H_extra https://example.org/av456 bilibili://unsupported/av789";
        let links: Vec<_> = in_prose_with_video_ids(text)
            .map(|(range, target)| (&text[range], String::from(target)))
            .collect();
        assert_eq!(
            links,
            [
                ("BV1gciBYWE8H", "https://www.bilibili.com/video/BV1gciBYWE8H".into()),
                ("av123", "https://www.bilibili.com/video/av123".into()),
                ("https://example.org/av456", "https://example.org/av456".into()),
            ]
        );
    }

    #[test]
    fn only_autolinks_unschemed_web_addresses_with_native_targets() {
        let text = "//www.bilibili.com/v/topic/detail?topic_id=456 space.bilibili.com/123/lists/456?type=series example.org/path";
        let targets = in_prose(text).map(|(_, url)| String::from(url)).collect::<Vec<_>>();
        assert_eq!(
            targets,
            [
                "https://www.bilibili.com/v/topic/detail?topic_id=456",
                "https://space.bilibili.com/123/lists/456?type=series",
            ]
        );
    }

    #[test]
    fn escapes_description_text_and_links_without_changing_seek_targets() {
        let description = "<片段 & \"说明\">\n1:02:03 和 0:15 bilibili://video/123?p=2&t=37, BILI22.CN/abc。 https://example.com/?a=1&b=2";
        assert_eq!(
            description_markup(description).as_deref(),
            Some(concat!(
                "<p>&lt;片段 &amp; &quot;说明&quot;&gt;<br>",
                "<a href=\"#time-3723\">1:02:03</a> 和 <a href=\"#time-15\">0:15</a> ",
                "<a href=\"bilibili://video/123?p=2&amp;t=37\">bilibili://video/123?p=2&amp;t=37</a>, ",
                "<a href=\"https://bili22.cn/abc\">BILI22.CN/abc</a>。 ",
                "<a href=\"https://example.com/?a=1&amp;b=2\">https://example.com/?a=1&amp;b=2</a></p>",
            )),
        );
        assert_eq!(description_markup("file://path/00:15 bilibili://unsupported/123"), None);
    }
}
