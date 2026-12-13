pub(crate) use app_core::pgc_reviews::*;
use std::num::NonZeroU64;

use serde::Deserialize;

use http::{HeaderValue, header};

use app_core::article::ArticleSource;

use crate::bilibili::network::ResponseRead;

use super::{API, Api, Envelope, Flag, RequestError, WEB_ORIGIN, api_error, http_error};

impl Reviews for Api {
    fn pgc_reviews(
        &self,
        media_id: NonZeroU64,
        kind: ReviewKind,
        sort: ReviewSort,
        cursor: Option<&ReviewCursor>,
        cookie: Option<&HeaderValue>,
    ) -> Result<ReviewPage, RequestError> {
        let path = match kind {
            ReviewKind::Long => "/pgc/review/long/list",
            ReviewKind::Short => "/pgc/review/short/list",
        };
        let sort = match sort {
            ReviewSort::Default => "0",
            ReviewSort::Newest => "1",
        };
        let id = media_id.to_string();
        let query = [
            ("media_id", id.as_str()),
            ("ps", "20"),
            ("sort", sort),
            ("web_location", "666.19"),
        ];
        let data: ReviewList = self
            .get_envelope(
                path,
                &media_url(media_id),
                query
                    .into_iter()
                    .chain(cursor.map(|cursor| ("cursor", cursor.0.as_str()))),
                cookie,
            )?
            .into_data()?;
        Ok(ReviewPage {
            total: data.total(cursor.is_some()),
            items: data
                .list
                .unwrap_or_default()
                .into_iter()
                .map(ReviewRow::into_review)
                .collect(),
            next: data
                .next
                .filter(|next| !next.is_empty() && next != "0")
                .map(ReviewCursor)
                .filter(|next| Some(next) != cursor),
        })
    }

    fn own_pgc_short_review(
        &self,
        media_id: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Option<OwnShortReview>, RequestError> {
        let response: UserReviewResponse = self
            .transport
            .get(format!("{API}/pgc/review/user"))
            .no_redirect()
            .header(header::ACCEPT, "application/json")
            .header(header::COOKIE, cookie)
            .header(header::REFERER, media_url(media_id))
            .query("media_id", media_id.to_string())
            .call()
            .map_err(http_error)?
            .read_json()
            .map_err(http_error)?;
        if response.code != 0 {
            return Err(api_error(response.code, response.message));
        }
        let review = response.result.and_then(|result| result.review).ok_or_else(|| {
            RequestError::Unavailable("哔哩哔哩未返回主账号的评分信息，请检查登录状态。".into())
        })?;
        Ok(review.short_review.and_then(|short| {
            Some(OwnShortReview {
                id: short.review_id.and_then(ReviewId::new)?,
                score: ReviewScore::from_points(short.score)
                    .or_else(|| ReviewScore::from_points(review.score)),
                content: short.content.unwrap_or_default(),
            })
        }))
    }

    fn submit_pgc_short_review(
        &self,
        media_id: NonZeroU64,
        action: ShortReviewAction,
        score: ReviewScore,
        content: String,
        cookie: &HeaderValue,
        csrf: &str,
    ) -> Result<Option<OwnShortReview>, RequestError> {
        if csrf.is_empty() {
            return Err(RequestError::Unavailable("当前登录缺少 CSRF 凭据，请重新登录。".into()));
        }
        if content.chars().count() > SHORT_REVIEW_LIMIT {
            return Err(RequestError::Unavailable(format!("短评最多 {SHORT_REVIEW_LIMIT} 字。")));
        }
        let (path, extra) = match action {
            ShortReviewAction::Publish { share_to_dynamics } => (
                "/pgc/review/short/post",
                share_to_dynamics.then_some(("share_feed", "1".to_owned())),
            ),
            ShortReviewAction::Edit(id) => {
                ("/pgc/review/short/modify", Some(("review_id", id.0.to_string())))
            }
        };
        let data = Envelope::<SubmitResponse>::read(
            self.transport
                .post(format!("{API}{path}"))
                .header(header::ACCEPT, "application/json")
                .header(header::COOKIE, cookie)
                .header(header::ORIGIN, WEB_ORIGIN)
                .header(header::REFERER, media_url(media_id))
                .send_form(
                    [
                        ("media_id", media_id.to_string()),
                        ("score", (score.stars() * 2).to_string()),
                        ("content", content.clone()),
                        ("csrf", csrf.to_owned()),
                    ]
                    .into_iter()
                    .chain(extra),
                )
                .map_err(http_error)?,
        )?
        .checked()?
        .unwrap_or_default();
        if data.need_captcha.is_some_and(Flag::enabled) {
            return Err(RequestError::Unavailable(
                "哔哩哔哩要求验证码，请前往作品网页完成验证。".into(),
            ));
        }
        let id = match action {
            ShortReviewAction::Publish { .. } => data.id.and_then(ReviewId::new),
            ShortReviewAction::Edit(id) => Some(id),
        };
        Ok(id.map(|id| OwnShortReview {
            id,
            score: Some(score),
            content: data.content.unwrap_or(content),
        }))
    }
}

fn media_url(media_id: NonZeroU64) -> String {
    super::pgc::SeasonLink::Media(media_id).address()
}

#[derive(Deserialize)]
struct ReviewList {
    list: Option<Vec<ReviewRow>>,
    next: Option<String>,
    count: Option<u64>,
    total: Option<u64>,
}

impl ReviewList {
    fn total(&self, more: bool) -> Option<u64> {
        let empty = !more && self.list.as_ref().is_some_and(Vec::is_empty);
        self.total
            .into_iter()
            .chain(self.count)
            .find(|&count| count > 0 || empty)
    }
}

#[derive(Deserialize)]
struct ReviewRow {
    review_id: Option<u64>,
    article_id: Option<u64>,
    url: Option<String>,
    author: Option<ReviewAuthor>,
    stat: Option<ReviewStat>,
    mid: Option<u64>,
    title: Option<String>,
    content: Option<String>,
    push_time_str: Option<String>,
    score: Option<i64>,
}

impl ReviewRow {
    fn into_review(self) -> Review {
        let article = self
            .url
            .as_deref()
            .and_then(app_core::links::web_url)
            .and_then(|(url, _)| ArticleSource::from_url(&url))
            .or_else(|| NonZeroU64::new(self.article_id?).map(ArticleSource::Read));
        let author = self.author.unwrap_or_default();
        Review {
            id: self.review_id.and_then(ReviewId::new),
            author_id: author
                .mid
                .and_then(NonZeroU64::new)
                .or_else(|| NonZeroU64::new(self.mid?)),
            avatar: author.avatar.as_deref().and_then(super::image_url).map(Into::into),
            likes: self.stat.and_then(|stat| stat.likes),
            author: author
                .uname
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "哔哩哔哩用户".into()),
            title: self.title.filter(|text| !text.is_empty()),
            content: self.content.unwrap_or_default(),
            date: self.push_time_str.filter(|date| !date.is_empty()),
            score: ReviewScore::from_points(self.score),
            article,
        }
    }
}

#[derive(Default, Deserialize)]
struct ReviewAuthor {
    avatar: Option<String>,
    mid: Option<u64>,
    uname: Option<String>,
}

#[derive(Deserialize)]
struct ReviewStat {
    likes: Option<u64>,
}

#[derive(Deserialize)]
struct UserReviewResponse {
    code: i32,
    message: Option<String>,
    result: Option<UserReviewResult>,
}

#[derive(Deserialize)]
struct UserReviewResult {
    review: Option<UserReview>,
}

#[derive(Deserialize)]
struct UserReview {
    score: Option<i64>,
    short_review: Option<UserShortReview>,
}

#[derive(Deserialize)]
struct UserShortReview {
    review_id: Option<u64>,
    score: Option<i64>,
    content: Option<String>,
}

#[derive(Default, Deserialize)]
struct SubmitResponse {
    id: Option<u64>,
    content: Option<String>,
    need_captcha: Option<Flag>,
}

#[cfg(test)]
mod tests {
    use super::{ArticleSource, ReviewList, ReviewRow};
    use std::num::NonZeroU64;

    #[test]
    fn resolves_native_long_reviews_and_falls_back_to_the_article_id() -> serde_json::Result<()> {
        let id = NonZeroU64::MIN;
        for (json, expected) in [
            (
                r#"{"url":"https://www.bilibili.com/read/cv1"}"#,
                Some(ArticleSource::Read(id)),
            ),
            (
                r#"{"url":"//www.bilibili.com/opus/1","article_id":2}"#,
                Some(ArticleSource::Opus(id)),
            ),
            (
                r#"{"url":"https://www.bilibili.com/read/cv0","article_id":1}"#,
                Some(ArticleSource::Read(id)),
            ),
            (r#"{"article_id":1}"#, Some(ArticleSource::Read(id))),
            (r#"{"url":"https://example.com/read/cv1","article_id":0}"#, None),
        ] {
            let row: ReviewRow = serde_json::from_str(json)?;
            let article = row.into_review().article;
            assert_eq!(article, expected);
            if let Some(article) = article {
                assert_eq!(ArticleSource::from_url(&article.url()), Some(article));
            }
        }
        Ok(())
    }

    #[test]
    fn zero_totals_are_unknown_for_nonempty_or_paginated_reviews() -> serde_json::Result<()> {
        let mut data: ReviewList = serde_json::from_str(r#"{"total":0,"count":0,"list":[{}]}"#)?;
        assert_eq!(data.total(false), None);
        data.count = Some(7);
        assert_eq!(data.total(false), Some(7));
        let empty: ReviewList = serde_json::from_str(r#"{"total":0,"list":[]}"#)?;
        assert_eq!(empty.total(false), Some(0));
        assert_eq!(empty.total(true), None);
        Ok(())
    }

    #[test]
    fn maps_review_avatar_and_likes() -> serde_json::Result<()> {
        let row: super::ReviewRow = serde_json::from_str(
            r#"{"author":{"avatar":"//i0.hdslb.com/bfs/face/a.jpg"},"stat":{"likes":42}}"#,
        )?;
        let review = row.into_review();
        assert_eq!(review.avatar.as_deref(), Some("https://i0.hdslb.com/bfs/face/a.jpg"));
        assert_eq!(review.likes, Some(42));
        Ok(())
    }
}
