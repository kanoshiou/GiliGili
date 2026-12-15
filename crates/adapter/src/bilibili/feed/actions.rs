use std::{collections::HashSet, num::NonZeroU64, time::Instant};

use app_core::feed::FeedActions;
use http::{HeaderValue, header};
use serde_json::json;

use super::{
    APP, APP_AGENT, Api, AppFeedback, FeedbackKind, FeedbackReason, RequestError, SITE, VideoId,
    checked, feed_data,
    response::{array, id, uint},
    sign_app_query,
};

impl FeedActions for Api {
    fn app_feedback(
        &self,
        access_key: &str,
        feedback: &AppFeedback,
        reason: &FeedbackReason,
        undo: bool,
    ) -> Result<(), RequestError> {
        if !feedback.reasons.contains(reason) {
            return Err(RequestError::Unavailable("此推荐没有该反馈原因。".into()));
        }
        let suffix = if undo { "/cancel" } else { "" };
        let mut params = vec![
            ("access_key", access_key.to_owned()),
            ("goto", feedback.goto.clone()),
            ("id", feedback.id.to_string()),
            ("build", "1".into()),
            ("mobi_app", "android".into()),
        ];
        if !undo {
            let key = match reason.kind {
                FeedbackKind::Dislike => "reason_id",
                FeedbackKind::Report => "feedback_id",
            };
            params.push((key, reason.id.to_string()));
            if let Some(extend) = &reason.extend {
                params.push(("extend", extend.clone()));
            }
        }
        let response = self
            .transport
            .get(format!("{APP}/x/feed/dislike{suffix}"))
            .independent()
            .no_retry()
            .no_redirect()
            .header(header::ACCEPT, "application/json")
            .header(header::USER_AGENT, APP_AGENT)
            .query_pairs(sign_app_query(params)?)
            .call();
        checked(&self.read_feed_response(response)?)
    }

    fn web_dislike(&self, access_key: &str, aid: NonZeroU64, undo: bool) -> Result<(), RequestError> {
        let fields = sign_app_query([
            ("aid", aid.to_string()),
            ("dislike", if undo { "1" } else { "0" }.into()),
            ("access_key", access_key.into()),
        ])?;
        let response = self
            .transport
            .post(format!("{APP}/x/v2/view/dislike"))
            .header(header::ACCEPT, "application/json")
            .header(header::USER_AGENT, APP_AGENT)
            .send_form(fields);
        checked(&self.read_feed_response(response)?)
    }

    fn watch_later(&self, cookie: &HeaderValue, csrf: &str, id: &VideoId) -> Result<(), RequestError> {
        let video = match id {
            VideoId::Bv(bvid) => ("bvid", bvid.to_string()),
            VideoId::Av(aid) => ("aid", aid.to_string()),
        };
        self.web_post("/x/v2/history/toview/add", cookie, csrf, [video], [])
    }

    fn block_creator(
        &self,
        cookie: &HeaderValue,
        csrf: &str,
        uid: NonZeroU64,
    ) -> Result<(), RequestError> {
        self.web_post(
            "/x/relation/modify",
            cookie,
            csrf,
            [
                ("fid", uid.to_string()),
                ("act", "5".into()),
                ("re_src", "11".into()),
                ("gaia_source", "web_main".into()),
                ("spmid", "333.1387".into()),
                (
                    "extend_content",
                    json!({"entity": "user", "entity_id": uid, "fp": super::super::USER_AGENT})
                        .to_string(),
                ),
            ],
            [
                ("statistics", r#"{"appId":100,"platform":5}"#),
                (
                    "x-bili-device-req-json",
                    r#"{"platform":"web","device":"pc","spmid":"333.1387"}"#,
                ),
            ],
        )?;
        self.blocklists.clear();
        Ok(())
    }

    fn blocked_creators(&self, cookie: &HeaderValue) -> Result<HashSet<NonZeroU64>, RequestError> {
        self.blocklists
            .get(Some(cookie), Instant::now, || self.fetch_blocked_creators(cookie))
    }
}

impl Api {
    fn fetch_blocked_creators(&self, cookie: &HeaderValue) -> Result<HashSet<NonZeroU64>, RequestError> {
        const SIZE: u32 = 50;
        let mut result = HashSet::new();
        for page in 1_u32.. {
            let data = feed_data(self.feed_get(
                "/x/relation/blacks",
                [
                    ("pn", page.to_string()),
                    ("ps", SIZE.to_string()),
                    ("re_version", "0".into()),
                    ("jsonp", "jsonp".into()),
                ],
                SITE,
                Some(cookie),
            )?)?;
            let total = uint(&data["total"]);
            if total == Some(0) {
                break;
            }
            let rows = array(&data["list"])?;
            let previous = result.len();
            result.extend(rows.iter().filter_map(|row| id(&row["mid"])));
            if rows.len() < SIZE as usize
                || total.is_some_and(|total| u64::from(page) * u64::from(SIZE) >= total)
                || result.len() == previous
            {
                break;
            }
        }
        Ok(result)
    }
}
