use std::{
    cell::OnceCell,
    collections::HashMap,
    num::NonZeroU64,
    ops::{Deref, Range},
    rc::Rc,
    sync::{Arc, LazyLock},
};

use app_core::{
    comments::Picture,
    dynamics::{FeedItem, Post, ReservationControl, ReservationUpdate, Segment, Stats, Topic},
};
use gpui_kit::SharedString;
use regex::Regex;
use url::Url;

use ui_core::content_links;

use super::actions::segment_text;

pub(super) enum FeedRow {
    Post(PostSnapshot),
    Folded(String),
}

impl From<FeedItem> for FeedRow {
    fn from(item: FeedItem) -> Self {
        match item {
            FeedItem::Post(post) => Self::Post(PostSnapshot::from(*post)),
            FeedItem::Folded(label) => Self::Folded(label),
        }
    }
}

pub(super) struct PostSnapshot {
    post: Rc<Post>,
    prepared: OnceCell<Box<PreparedCard>>,
}

impl From<Post> for PostSnapshot {
    fn from(post: Post) -> Self {
        Self { post: Rc::new(post), prepared: OnceCell::new() }
    }
}

impl Deref for PostSnapshot {
    type Target = Post;

    fn deref(&self) -> &Post {
        &self.post
    }
}

impl PostSnapshot {
    pub(super) fn handle(&self) -> Rc<Post> {
        self.post.clone()
    }

    fn prepared(&self) -> &PreparedCard {
        self.prepared.get_or_init(Box::default)
    }

    pub(super) fn prepare(&mut self) -> bool {
        if self.prepared.get().is_some() {
            return false;
        }
        self.prepared = OnceCell::from(Box::default());
        true
    }

    pub(super) fn discard_prepared(&mut self) {
        self.prepared.take();
    }

    pub(super) fn content(&self) -> CardContent<'_> {
        CardContent { post: self, prepared: &self.prepared().main }
    }

    pub(super) fn quoted_content(&self) -> Option<CardContent<'_>> {
        self.original
            .as_deref()
            .map(|post| CardContent { post, prepared: &self.prepared().quoted })
    }

    pub(super) fn stats_mut(&mut self) -> &mut Stats {
        &mut Rc::make_mut(&mut self.post).stats
    }

    pub(super) fn set_pinned(&mut self, pinned: bool) {
        if self.pinned != pinned {
            Rc::make_mut(&mut self.post).pinned = pinned;
        }
    }

    pub(super) fn set_private(&mut self, private: bool) {
        if self.private != private {
            Rc::make_mut(&mut self.post).private = private;
        }
    }

    pub(super) fn update_reservation(&mut self, id: NonZeroU64, update: &ReservationUpdate) {
        let matches = |post: &Post| {
            post.reservation.as_ref().is_some_and(|reservation| {
                reservation.id == id && matches!(reservation.control, ReservationControl::Toggle(_))
            })
        };
        if !std::iter::successors(Some(&**self), |post| post.original.as_deref()).any(matches) {
            return;
        }
        let mut row = Some(Rc::make_mut(&mut self.post));
        while let Some(post) = row {
            if let Some(reservation) = &mut post.reservation
                && reservation.id == id
                && let ReservationControl::Toggle(toggle) = &mut reservation.control
            {
                toggle.status = update.status;
                if let Some(total) = update.total {
                    reservation.total = Some(total);
                }
                if let Some(text) = &update.participation {
                    reservation.participation = Some(text.clone());
                }
            }
            row = post.original.as_deref_mut();
        }
    }
}

#[derive(Default)]
struct PreparedCard {
    main: PreparedContent,
    quoted: PreparedContent,
}

#[derive(Default)]
struct PreparedContent {
    body: OnceCell<Rc<BodyPlan>>,
    pictures: OnceCell<Arc<[Picture]>>,
}

pub(super) struct CardContent<'a> {
    pub(super) post: &'a Post,
    prepared: &'a PreparedContent,
}

impl CardContent<'_> {
    pub(super) fn body(&self) -> &Rc<BodyPlan> {
        self.prepared
            .body
            .get_or_init(|| Rc::new(BodyPlan::new(&self.post.body, self.post.topic.as_ref())))
    }

    pub(super) fn pictures(&self) -> &Arc<[Picture]> {
        self.prepared.pictures.get_or_init(|| self.post.pictures.clone().into())
    }
}

pub(super) struct BodyPlan {
    pub(super) text: SharedString,
    pub(super) spans: Vec<Span>,
    pub(super) long: bool,
}

pub(super) struct Span {
    pub(super) range: Range<usize>,
    pub(super) kind: SpanKind,
}

pub(super) enum SpanKind {
    Accent(Option<TextAction>),
    Emoji { token: String, url: Option<String> },
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum TextAction {
    User(NonZeroU64),
    Topic(Topic),
    Search(String),
    Link(Url),
}

#[expect(
    clippy::expect_used,
    reason = "the emote pattern is a fixed regular expression"
)]
static EMOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\[\]\r\n]+\]").expect("emote token"));

pub fn has_emote_token(text: &str) -> bool {
    EMOTES.is_match(text)
}

impl BodyPlan {
    pub(super) fn upload(title: &str, emotes: Option<&HashMap<String, String>>) -> Self {
        let mut text = String::with_capacity(title.len());
        let mut spans = Vec::new();
        let mut end = 0;
        for range in topic_ranges(title) {
            text.push_str(&title[end..range.start]);
            if range.start > 0 {
                text.push('\u{200b}');
            }
            let start = text.len();
            for ch in title[range.clone()].chars() {
                if text.len() > start {
                    text.push('\u{2060}');
                }
                text.push(ch);
            }
            spans.push(Span {
                range: start..text.len(),
                kind: SpanKind::Accent(None),
            });
            end = range.end;
        }
        text.push_str(&title[end..]);
        if let Some(emotes) = emotes {
            for token in EMOTES.find_iter(&text) {
                if let Some(url) = emotes.get(token.as_str()) {
                    spans.push(Span {
                        range: token.range(),
                        kind: SpanKind::Emoji {
                            token: token.as_str().into(),
                            url: Some(url.clone()),
                        },
                    });
                }
            }
            spans.sort_by_key(|span| span.range.start);
        }
        Self { text: text.into(), spans, long: false }
    }

    pub(super) fn new(segments: &[Segment], topic: Option<&Topic>) -> Self {
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut chars = 0;
        let mut lines = 0;
        for segment in segments {
            chars += segment.text().chars().count();
            lines += segment.text().matches('\n').count();

            let start = text.len();
            if matches!(segment, Segment::Lottery { .. }) {
                text.push_str("🎁 ");
            }
            text.push_str(&segment_text(segment));
            let kind = match segment {
                Segment::Text(plain) => {
                    spans.extend(plain_actions(plain, topic).into_iter().map(|(range, action)| Span {
                        range: start + range.start..start + range.end,
                        kind: SpanKind::Accent(Some(action)),
                    }));
                    continue;
                }
                Segment::Mention(person) => SpanKind::Accent(Some(TextAction::User(person.id))),
                Segment::Topic(topic) => SpanKind::Accent(Some(TextAction::Topic(topic.clone()))),
                Segment::Link { url, .. } => SpanKind::Accent(Some(TextAction::Link(url.clone()))),
                Segment::Lottery { url, .. } => SpanKind::Accent(url.clone().map(TextAction::Link)),
                Segment::Emoji { token, url } => {
                    SpanKind::Emoji { token: token.clone(), url: url.clone() }
                }
            };
            spans.push(Span { range: start..text.len(), kind });
        }
        Self {
            text: text.into(),
            spans,
            long: chars > 230 || lines > 4,
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "the topic pattern is a fixed regular expression"
)]
static TOPICS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#[\p{L}\p{N}_·]+(?:\.[\p{L}\p{N}_·]+)*#?").expect("dynamic topic"));

pub fn topic_ranges(text: &str) -> impl Iterator<Item = Range<usize>> {
    plain_actions(text, None)
        .into_iter()
        .filter_map(move |(range, action)| {
            (matches!(action, TextAction::Search(_)) && text[range.clone()].ends_with('#'))
                .then_some(range)
        })
}

fn plain_actions(plain: &str, topic: Option<&Topic>) -> Vec<(Range<usize>, TextAction)> {
    let topics = |range: Range<usize>| {
        let start = range.start;
        TOPICS.find_iter(&plain[range]).filter_map(move |tag| {
            let range = start + tag.start()..start + tag.end();
            if plain[..range.start].ends_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '/') {
                return None;
            }
            let name = tag.as_str().trim_matches('#');
            let action = topic.filter(|topic| topic.name == name).map_or_else(
                || TextAction::Search(name.into()),
                |topic| TextAction::Topic(topic.clone()),
            );
            Some((range, action))
        })
    };
    let mut actions = Vec::new();
    let mut start = 0;
    for (range, url) in content_links::in_prose(plain) {
        actions.extend(topics(start..range.start));
        start = range.end;
        actions.push((range, TextAction::Link(url)));
    }
    actions.extend(topics(start..plain.len()));
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::dynamics::{DynamicId, Reservation, ReservationToggle};

    fn post(text: &str) -> Post {
        Post {
            id: DynamicId(NonZeroU64::MIN),
            author: None,
            published: String::new(),
            published_action: None,
            title: String::new(),
            body: vec![Segment::Text(text.into())],
            caption: None,
            commercial: false,
            pictures: Vec::new(),
            topic: None,
            original: None,
            media: None,
            stats: Stats::default(),
            pinned: false,
            private: false,
            vote: None,
            vote_title: None,
            reservation: None,
            comment_subject: None,
            folded: None,
            folded_ids: Vec::new(),
            full_text_in_opus: false,
            comments_closed: false,
            comments_selected: false,
        }
    }

    #[test]
    fn content_belongs_to_the_snapshot_and_survives_metadata_updates() {
        let mut original = post("quoted");
        original.reservation = Some(Reservation {
            id: NonZeroU64::MIN,
            title: "预约".into(),
            time: None,
            participation: None,
            total: None,
            control: ReservationControl::Toggle(ReservationToggle {
                status: 0,
                checked_status: 1,
                check_label: "取消预约".into(),
                uncheck_label: "预约".into(),
            }),
        });
        let mut summary = post("summary");
        summary.original = Some(Box::new(original));
        let mut summary = PostSnapshot::from(summary);
        let full = PostSnapshot::from(post("full text"));
        let clicked = summary.handle();
        let plan = summary.content().body().clone();
        let quote = summary.quoted_content().unwrap().body().clone();
        assert_eq!(summary.id, full.id);
        assert_eq!(plan.text.as_ref(), "summary");
        assert_eq!(quote.text.as_ref(), "quoted");
        assert_eq!(full.content().body().text.as_ref(), "full text");

        let update = ReservationUpdate {
            status: 1,
            total: Some(10),
            participation: Some("10 人参与".into()),
        };
        summary.update_reservation(NonZeroU64::new(2).unwrap(), &update);
        assert!(Rc::ptr_eq(&clicked, &summary.handle()));
        summary.update_reservation(NonZeroU64::MIN, &update);
        assert_eq!(
            summary
                .quoted_content()
                .unwrap()
                .post
                .reservation
                .as_ref()
                .unwrap()
                .total,
            Some(10)
        );
        assert_eq!(clicked.original.as_ref().unwrap().reservation.as_ref().unwrap().total, None);
        summary.stats_mut().comments = 5;
        assert_eq!(clicked.stats.comments, 0);
        assert!(Rc::ptr_eq(&plan, summary.content().body()));
        assert!(Rc::ptr_eq(&quote, summary.quoted_content().unwrap().body()));
    }

    #[test]
    fn long_thresholds_use_source_characters_and_line_breaks() {
        for (text, long) in [
            ("字".repeat(230), false),
            ("字".repeat(231), true),
            ("字\n".repeat(4), false),
            ("字\n".repeat(5), true),
        ] {
            assert_eq!(BodyPlan::new(&[Segment::Text(text)], None).long, long);
        }
    }

    #[test]
    fn topic_tags_allow_internal_periods() {
        let tags: Vec<_> = TOPICS
            .find_iter("更新 #鸣潮4.0版本#、#鸣潮4.0版本. 和 #句末。")
            .map(|matched| matched.as_str())
            .collect();
        assert_eq!(tags, ["#鸣潮4.0版本#", "#鸣潮4.0版本", "#句末"]);
    }

    #[test]
    fn dynamic_plain_text_links_keep_fragments_and_surrounding_topics() {
        let address = "https://example.com/survey?a=1&b=2#survey";
        let text = format!("#问卷#\n链接见{address}，备用 http://example.net/。");
        let actions = plain_actions(&text, None)
            .into_iter()
            .map(|(range, action)| (&text[range], action))
            .collect::<Vec<_>>();
        assert_eq!(
            actions,
            [
                ("#问卷#", TextAction::Search("问卷".into())),
                (address, TextAction::Link(Url::parse(address).unwrap())),
                (
                    "http://example.net/",
                    TextAction::Link(Url::parse("http://example.net/").unwrap()),
                ),
            ]
        );
    }
}
