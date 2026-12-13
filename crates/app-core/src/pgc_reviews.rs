use crate::{RequestError, article::ArticleSource};
use http::HeaderValue;
use std::num::NonZeroU64;

pub const SHORT_REVIEW_LIMIT: usize = 100;

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub enum ReviewKind {
    #[default]
    Long,
    Short,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum ReviewSort {
    #[default]
    Default,
    Newest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewCursor(pub String);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReviewId(pub NonZeroU64);

impl ReviewId {
    pub fn new(id: u64) -> Option<Self> {
        NonZeroU64::new(id).map(Self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum ReviewScore {
    One = 1,
    Two,
    Three,
    Four,
    Five,
}

impl ReviewScore {
    pub const ALL: [Self; 5] = [Self::One, Self::Two, Self::Three, Self::Four, Self::Five];

    pub fn from_points(points: Option<i64>) -> Option<Self> {
        let points = points?;
        if !(2..=10).contains(&points) {
            return None;
        }
        Self::ALL
            .into_iter()
            .find(|score| i64::from(score.stars()) == points / 2)
    }

    pub fn stars(self) -> u8 {
        self as u8
    }
}

pub struct ReviewPage {
    pub items: Vec<Review>,
    pub next: Option<ReviewCursor>,
    pub total: Option<u64>,
}

#[derive(Clone)]
pub struct Review {
    pub id: Option<ReviewId>,
    pub author_id: Option<NonZeroU64>,
    pub author: String,
    pub avatar: Option<String>,
    pub likes: Option<u64>,
    pub title: Option<String>,
    pub content: String,
    pub date: Option<String>,
    pub score: Option<ReviewScore>,
    pub article: Option<ArticleSource>,
}

#[derive(Clone)]
pub struct OwnShortReview {
    pub id: ReviewId,
    pub score: Option<ReviewScore>,
    pub content: String,
}

#[derive(Clone, Copy)]
pub enum ShortReviewAction {
    Publish { share_to_dynamics: bool },
    Edit(ReviewId),
}

pub trait Reviews {
    fn pgc_reviews(
        &self,
        media_id: NonZeroU64,
        kind: ReviewKind,
        sort: ReviewSort,
        cursor: Option<&ReviewCursor>,
        cookie: Option<&HeaderValue>,
    ) -> Result<ReviewPage, RequestError>;

    fn own_pgc_short_review(
        &self,
        media_id: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Option<OwnShortReview>, RequestError>;

    fn submit_pgc_short_review(
        &self,
        media_id: NonZeroU64,
        action: ShortReviewAction,
        score: ReviewScore,
        content: String,
        cookie: &HeaderValue,
        csrf: &str,
    ) -> Result<Option<OwnShortReview>, RequestError>;
}
