use std::num::NonZeroU64;

use app_core::segments::{
    Action, Category, CommunitySegment, ConnectionError, LOOKUP_TIMEOUT, PgcKind, SegmentSpec, Segments,
    Vote, server_url, valid_user_id,
};
use http::{StatusCode, header};
use reqwest::blocking::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::{Api, RequestError, links::Bvid};
use crate::bilibili::network::{HttpError, ResponseRead};

const CLIENT: &str = concat!("GiliGili/", env!("CARGO_PKG_VERSION"));
const SKIP_SEGMENTS_ROUTE: &str = "skipSegments";
const NOT_FOUND_BODY_LIMIT: u64 = 128;

pub(super) fn pgc_kind(kind: &str) -> Option<PgcKind> {
    match kind {
        "CLIP_TYPE_OP" => Some(PgcKind::Opening),
        "CLIP_TYPE_ED" => Some(PgcKind::Ending),
        _ => None,
    }
}

fn endpoint(server: &str, route: &str) -> Result<Url, RequestError> {
    let server = server_url(server).map_err(|error| RequestError::Unavailable(error.into()))?;
    api_route(server, route).map_err(RequestError::from)
}

fn api_route(mut url: Url, route: &str) -> Result<Url, ConnectionError> {
    url.path_segments_mut()
        .map_err(|()| ConnectionError::InvalidAddress)?
        .pop_if_empty()
        .extend(["api", route]);
    Ok(url)
}

impl Api {
    fn lookup_segments(
        &self,
        server: &Url,
        bvid: &str,
        cid: NonZeroU64,
        categories: &[Category],
        refresh: bool,
    ) -> Result<Vec<CommunitySegment>, ConnectionError> {
        let server = server_url(server.as_str()).map_err(|_| ConnectionError::InvalidAddress)?;
        #[expect(
            clippy::expect_used,
            reason = "the categories are unit enum variants and JSON encodes them as strings in memory"
        )]
        let categories = serde_json::to_string(categories).expect("serialize category names");
        let request = self
            .transport
            .get(api_route(server, SKIP_SEGMENTS_ROUTE)?)
            .no_retry()
            .timeout(LOOKUP_TIMEOUT)
            .header(header::ACCEPT, "application/json")
            .header("origin", "GiliGili")
            .header("x-ext-version", env!("CARGO_PKG_VERSION"))
            .query("videoID", bvid)
            .query("cid", cid.to_string())
            .query("categories", categories);
        let request = if refresh {
            request.header("x-skip-cache", "1")
        } else {
            request
        };
        let response = request.call_allow_not_found().map_err(connection_error)?;
        read_lookup(response, cid)
    }
}

impl Segments for Api {
    fn community_segments(
        &self,
        server: &Url,
        bvid: &Bvid,
        cid: NonZeroU64,
        refresh: bool,
    ) -> Result<Vec<CommunitySegment>, ConnectionError> {
        self.lookup_segments(server, bvid.as_str(), cid, &Category::ALL, refresh)
    }

    fn probe_server(&self, server: &Url) -> Result<(), ConnectionError> {
        const PROBE_BVID: &str = "BV1bY4y1v7Mb";
        const PROBE_CID: NonZeroU64 = NonZeroU64::new(564_881_041).unwrap();
        self.lookup_segments(server, PROBE_BVID, PROBE_CID, &[Category::Jumpscare], false)
            .map(|_| ())
    }

    fn vote_segment(
        &self,
        server: &str,
        user_id: &str,
        uuid: &str,
        vote: Vote,
    ) -> Result<(), RequestError> {
        check_user_id(user_id)?;
        let request = self
            .transport
            .post(endpoint(server, "voteOnSponsorTime")?.as_str())
            .header("origin", "GiliGili")
            .header("x-ext-version", env!("CARGO_PKG_VERSION"))
            .query("UUID", uuid)
            .query("userID", user_id);
        let request = match vote {
            Vote::Up => request.query("type", "1"),
            Vote::Down => request.query("type", "0"),
            Vote::Category(category) => {
                let value = serde_json::to_value(category).map_err(|error| {
                    eprintln!("Community segment category encoding: {error}");
                    RequestError::Unavailable("无法构造片段类别。".into())
                })?;
                let name = value
                    .as_str()
                    .ok_or_else(|| RequestError::Unavailable("无法构造片段类别。".into()))?;
                request.query("category", name)
            }
        };
        check_write_status(request.call().map_err(request_error)?.status().as_u16())
    }

    fn submit_segments(
        &self,
        server: &str,
        user_id: &str,
        bvid: &Bvid,
        cid: NonZeroU64,
        duration: f64,
        segments: &[SegmentSpec],
    ) -> Result<(), RequestError> {
        check_user_id(user_id)?;
        if !duration.is_finite()
            || duration <= 0.
            || segments.is_empty()
            || segments
                .iter()
                .any(|segment| segment.behavior().times(0.)[1] > duration)
        {
            return Err(RequestError::Unavailable("请检查片段时间。".into()));
        }
        #[derive(Serialize)]
        struct Submission {
            segment: [f64; 2],
            category: Category,
            #[serde(rename = "actionType")]
            action: Action,
        }
        let segments = segments
            .iter()
            .map(|spec| Submission {
                segment: spec.behavior().times(0.),
                category: spec.category(),
                action: spec.behavior().action(),
            })
            .collect::<Vec<_>>();
        let response = self
            .transport
            .post(endpoint(server, SKIP_SEGMENTS_ROUTE)?.as_str())
            .header("origin", "GiliGili")
            .header("x-ext-version", env!("CARGO_PKG_VERSION"))
            .send_json(serde_json::json!({
                "videoID": bvid.as_str(),
                "cid": cid.to_string(),
                "userID": user_id,
                "userAgent": CLIENT,
                "videoDuration": duration,
                "segments": segments,
            }))
            .map_err(request_error)?;
        check_write_status(response.status().as_u16())
    }
}

fn check_user_id(user_id: &str) -> Result<(), RequestError> {
    if !valid_user_id(user_id) {
        return Err(RequestError::Unavailable("请在设置中填写有效的私人用户 ID。".into()));
    }
    Ok(())
}

fn check_write_status(code: u16) -> Result<(), RequestError> {
    if (200..300).contains(&code) {
        return Ok(());
    }
    Err(request_error(HttpError::StatusCode(code)))
}

#[derive(Deserialize)]
struct WireSegment {
    segment: [f64; 2],
    category: String,
    #[serde(rename = "actionType")]
    action: String,
    #[serde(rename = "UUID")]
    uuid: Option<String>,
    cid: String,
    description: Option<String>,
}

fn read_lookup(
    mut response: Response,
    cid: NonZeroU64,
) -> Result<Vec<CommunitySegment>, ConnectionError> {
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        let plain_text = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/plain"));
        if plain_text
            && response
                .read_bytes(NOT_FOUND_BODY_LIMIT)
                .map_err(connection_error)?
                .trim_ascii()
                == b"Not Found"
        {
            return Ok(Vec::new());
        }
        return Err(ConnectionError::UnsupportedResponse);
    }
    if !status.is_success() {
        return Err(ConnectionError::HttpStatus(status.as_u16()));
    }
    decode_segments(response.read_json().map_err(connection_error)?, cid)
}

fn decode_segments(
    entries: Vec<Value>,
    cid: NonZeroU64,
) -> Result<Vec<CommunitySegment>, ConnectionError> {
    let mut segments = Vec::new();
    for entry in entries {
        if !entry.is_object() {
            return Err(ConnectionError::UnsupportedResponse);
        }
        let entry: WireSegment =
            serde_json::from_value(entry).map_err(|_| ConnectionError::UnsupportedResponse)?;
        let entry_cid: NonZeroU64 =
            entry.cid.parse().map_err(|_| ConnectionError::UnsupportedResponse)?;
        if cid != entry_cid {
            continue;
        }
        let (Ok(category), Ok(action)) = (
            serde_json::from_value(Value::String(entry.category)),
            serde_json::from_value(Value::String(entry.action)),
        ) else {
            continue;
        };
        let Some(spec) = SegmentSpec::new(category, action, entry.segment) else {
            continue;
        };
        segments.push(CommunitySegment {
            spec,
            uuid: entry.uuid.filter(|id| !id.trim().is_empty()),
            description: entry.description.filter(|description| !description.trim().is_empty()),
        });
    }
    segments.sort_by(|left, right| {
        left.spec.behavior().times(0.)[0].total_cmp(&right.spec.behavior().times(0.)[0])
    });
    Ok(segments)
}

fn connection_error(error: HttpError) -> ConnectionError {
    match error {
        HttpError::StatusCode(code) => ConnectionError::HttpStatus(code),
        HttpError::Timeout => ConnectionError::Timeout,
        HttpError::InvalidResponse | HttpError::InvalidJson { .. } => {
            ConnectionError::UnsupportedResponse
        }
        HttpError::Cooldown(..) | HttpError::Transport | HttpError::Cancelled | HttpError::Offline => {
            ConnectionError::Unreachable
        }
    }
}

fn request_error(error: HttpError) -> RequestError {
    RequestError::Retryable(match error {
        HttpError::StatusCode(403) => "空降助手的审核拒绝了本次请求（HTTP 403）。".into(),
        HttpError::StatusCode(409) => "空降助手已收到相同的片段（HTTP 409）。".into(),
        HttpError::StatusCode(429) => "提交过于频繁，请稍后再试（HTTP 429）。".into(),
        HttpError::StatusCode(code) => format!("空降助手返回 HTTP {code}。"),
        HttpError::Timeout => "请求空降助手超时。".into(),
        HttpError::InvalidResponse | HttpError::InvalidJson { .. } => {
            "空降助手返回的数据格式有误。".into()
        }
        _ => "无法完成对空降助手的请求。".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup_response(
        status: u16,
        content_type: &str,
        body: &str,
    ) -> Result<Vec<CommunitySegment>, ConnectionError> {
        let response = http::Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .body(body.to_owned())
            .unwrap();
        read_lookup(response.into(), NonZeroU64::MIN)
    }

    #[test]
    fn recognizes_empty_api_responses_but_rejects_unrelated_404s() {
        assert_eq!(lookup_response(200, "application/json", "[]"), Ok(vec![]));
        assert_eq!(lookup_response(404, "text/plain; charset=utf-8", "Not Found"), Ok(vec![]));
        assert_eq!(
            lookup_response(404, "text/html", "<html><h1>404 Not Found</h1></html>"),
            Err(ConnectionError::UnsupportedResponse)
        );
        assert_eq!(
            lookup_response(404, "text/plain", "Cannot GET /api/skipSegments"),
            Err(ConnectionError::UnsupportedResponse)
        );
    }

    #[test]
    fn bounds_legacy_empty_responses_and_preserves_http_failures() {
        let body = format!("{}Not Found", " ".repeat(NOT_FOUND_BODY_LIMIT as usize));
        assert_eq!(
            lookup_response(404, "text/plain", &body),
            Err(ConnectionError::UnsupportedResponse)
        );
        assert_eq!(
            lookup_response(503, "application/json", "[]"),
            Err(ConnectionError::HttpStatus(503))
        );
    }

    #[test]
    fn malformed_array_is_not_a_healthy_empty_lookup() {
        assert_eq!(
            lookup_response(200, "application/json", "[{}]"),
            Err(ConnectionError::UnsupportedResponse)
        );
    }

    #[test]
    fn keeps_server_prefix_and_rejects_addresses_with_credentials() {
        assert_eq!(
            endpoint("https://bsbsb.top/test/", "skipSegments").unwrap().as_str(),
            "https://bsbsb.top/test/api/skipSegments"
        );
        assert!(server_url("https://secret@bsbsb.top").is_err());
        assert!(server_url("http://bsbsb.top").is_err());
    }

    #[test]
    fn decodes_valid_records_and_filters_wrong_parts_and_invalid_combinations() {
        let decoded = decode_segments(vec![
            serde_json::json!({"cid":"7","UUID":"one","segment":[2.,4.],"category":"jumpscare","actionType":"mute"}),
            serde_json::json!({"cid":"8","UUID":"two","segment":[6.,8.],"category":"sponsor","actionType":"skip"}),
            serde_json::json!({"cid":"7","UUID":"three","segment":[6.,8.],"category":"jumpscare","actionType":"skip"}),
            serde_json::json!({"cid":"7","segment":[0.,0.],"category":"exclusive_access","actionType":"full"}),
            serde_json::json!({"cid":"7","segment":[5.,5.],"category":"poi_highlight","actionType":"poi"}),
        ], NonZeroU64::new(7).unwrap()).unwrap();
        assert_eq!(
            decoded
                .iter()
                .map(|record| record.spec.behavior().action())
                .collect::<Vec<_>>(),
            [Action::Full, Action::Mute, Action::Poi]
        );
        assert_eq!(decoded[1].uuid.as_deref(), Some("one"));
    }
}
