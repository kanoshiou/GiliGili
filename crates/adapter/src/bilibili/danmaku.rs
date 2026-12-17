mod advanced;
mod mask;

use std::{
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use app_core::danmaku::{
    AccountRule, RuleChange, Action, ActionResult, BlockRule, BlockRules, Danmaku, DanmakuService,
    Draft, Expression, Index, Layer, Mode, Picture, Segment, SendColor, SentDanmaku, SendMode, SendSize,
    UserHash, mask::Track, segment_index,
};
use prost::Message;
use reqwest::{
    StatusCode,
    blocking::Response,
    header::{self, HeaderValue},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use advanced::parse_advanced;
use super::{
    ALREADY_LIKED, API, Api, Envelope, RequestError, SITE,
    accounts::{Buvid, Session},
    api_error, http_error, image_url,
    links::Bvid,
};
use crate::bilibili::network::{HttpError, ResponseRead};

const MASK_FILE_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct WireMask {
    cid: u64,
    fps: u32,
    mask_url: String,
}

const MAX_RGB: u32 = 0xff_ffff;
const VIP_COLOR: i32 = 60001;
const ACTION_SOURCE: [(&str, &str); 5] = [
    ("polaris_app_id", "100"),
    ("polaris_platform", "5"),
    ("spmid", "333.788.0.0"),
    ("from_spmid", "333.788.0.0"),
    ("statistics", r#"{"appId":100,"platform":5,"abtest":"","version":""}"#),
];

#[derive(Deserialize)]
struct WireRules {
    valid: NonZeroU64,
    rule: Vec<WireRule>,
}

#[derive(Deserialize)]
struct WireRule {
    id: NonZeroU64,
    mid: NonZeroU64,
    #[serde(rename = "type")]
    kind: u32,
    filter: String,
}

impl WireRules {
    fn decode(self, owner: NonZeroU64) -> Result<BlockRules, RequestError> {
        let mut rules = Vec::with_capacity(self.rule.len());
        let mut ids = std::collections::HashSet::with_capacity(self.rule.len());
        for row in self.rule {
            if row.mid != owner || !ids.insert(row.id) || row.filter.trim().is_empty() {
                return Err(invalid_data());
            }
            let value = match row.kind {
                0 => BlockRule::Keyword(row.filter),
                1 => BlockRule::Regex(row.filter),
                2 => BlockRule::User(UserHash::new(
                    u32::from_str_radix(&row.filter, 16).map_err(|_| invalid_data())?,
                )),
                _ => return Err(invalid_data()),
            };
            rules.push(AccountRule { id: Some(row.id), value });
        }
        Ok(BlockRules {
            owner,
            rules,
            synced_at: SystemTime::now(),
            valid_for: Duration::from_secs(self.valid.get()),
        })
    }
}

fn rule_form(change: &RuleChange) -> (&'static str, Vec<(&'static str, String)>) {
    match change {
        RuleChange::Remove(id) => ("/x/dm/filter/user/del", vec![("ids", id.to_string())]),
        RuleChange::AddKeyword(text) | RuleChange::AddRegex(text) => {
            let kind = if matches!(change, RuleChange::AddRegex(_)) {
                "1"
            } else {
                "0"
            };
            ("/x/dm/filter/user/add", vec![("type", kind.into()), ("filter", text.clone())])
        }
    }
}

impl DanmakuService for Api {
    fn change_block_rule(
        &self,
        session: &Session,
        buvid: Option<&Buvid>,
        change: &RuleChange,
    ) -> Result<(), RequestError> {
        let (endpoint, fields) = rule_form(change);
        self.web_post(
            endpoint,
            &session.cookie_header(buvid),
            session.csrf().unwrap_or_default(),
            fields,
            [],
        )
    }

    fn block_rules(&self, session: &Session, buvid: Option<&Buvid>) -> Result<BlockRules, RequestError> {
        let data: WireRules =
            self.get("/x/dm/filter/user", SITE, &[], Some(&session.cookie_header(buvid)))?;
        data.decode(session.account().mid)
    }

    fn danmaku_index(
        &self,
        bvid: &Bvid,
        aid: NonZeroU64,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Index, RequestError> {
        let mut response = self.danmaku_get(
            "/x/v2/dm/web/view",
            bvid,
            &[("type", "1"), ("oid", &cid.to_string()), ("pid", &aid.to_string())],
            cookie,
        )?;
        decode_index(&danmaku_bytes(&mut response)?).map_err(|_| invalid_data())
    }

    fn danmaku_segment(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        index: u64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<Segment>, RequestError> {
        let mut response = self.danmaku_get(
            "/x/v2/dm/web/seg.so",
            bvid,
            &[
                ("type", "1"),
                ("oid", &cid.to_string()),
                ("segment_index", &index.to_string()),
            ],
            cookie,
        )?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        decode_segment(&danmaku_bytes(&mut response)?)
            .map(Some)
            .map_err(|_| invalid_data())
    }

    fn send_danmaku(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        draft: &Draft,
        session: &Session,
        buvid: Option<&Buvid>,
    ) -> Result<SentDanmaku, RequestError> {
        if draft.text.trim().is_empty() {
            return Err(RequestError::Unavailable("请输入弹幕内容。".into()));
        }
        let progress = i32::try_from(draft.position.as_millis())
            .map_err(|_| RequestError::Unavailable("弹幕发送时间超出范围。".into()))?;
        let mode = match draft.mode {
            SendMode::Scroll => "1",
            SendMode::Top => "5",
            SendMode::Bottom => "4",
        };
        let size = match draft.size {
            SendSize::Small => "18",
            SendSize::Standard => "25",
        };
        let color = match draft.color {
            SendColor::Rgb(color) if color <= MAX_RGB => color,
            SendColor::Rgb(_) => return Err(RequestError::Unavailable("弹幕颜色无效。".into())),
            SendColor::Vip => MAX_RGB,
        };
        let rnd = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| RequestError::Retryable("系统时间无效，无法发送弹幕。".into()))?
            .as_micros();
        let mut fields = vec![
            ("type", "1".into()),
            ("oid", cid.to_string()),
            ("bvid", bvid.as_str().into()),
            ("progress", progress.to_string()),
            ("msg", draft.text.clone()),
            ("mode", mode.into()),
            ("fontsize", size.into()),
            ("color", color.to_string()),
            ("rnd", rnd.to_string()),
        ];
        if draft.color == SendColor::Vip {
            fields.push(("colorful", VIP_COLOR.to_string()));
        }
        let response: Envelope<Sent> =
            self.danmaku_post("/x/v2/dm/post", bvid, fields, session, buvid)?;
        required_data(response)?.into_sent()
    }

    fn danmaku_action(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        id: NonZeroU64,
        action: Action,
        session: &Session,
        buvid: Option<&Buvid>,
    ) -> Result<ActionResult, RequestError> {
        let mut fields = vec![("dmid", id.to_string())];
        let endpoint = match &action {
            Action::Like(liked) => {
                fields.extend([
                    ("op", if *liked { "1" } else { "2" }.into()),
                    ("oid", cid.to_string()),
                    ("platform", "web_player".into()),
                ]);
                "/x/v2/dm/thumbup/add"
            }
            Action::Report { reason, detail } => {
                if *reason == 11 && detail.trim().is_empty() {
                    return Err(RequestError::Unavailable("请填写举报详情。".into()));
                }
                fields.extend([
                    ("cid", cid.to_string()),
                    ("originCid", cid.to_string()),
                    ("reason", reason.to_string()),
                    ("block", "false".into()),
                ]);
                if !detail.trim().is_empty() {
                    fields.push(("content", detail.clone()));
                }
                "/x/dm/report/add"
            }
            Action::Recall => {
                fields.extend([("cid", cid.to_string()), ("type", "1".into())]);
                "/x/dm/recall"
            }
        };
        if !matches!(action, Action::Recall) {
            fields.extend(ACTION_SOURCE.map(|(name, value)| (name, value.into())));
        }
        let response: Envelope<Value> = self.danmaku_post(endpoint, bvid, fields, session, buvid)?;
        match (action, response.code) {
            (Action::Like(true), ALREADY_LIKED) | (Action::Like(false), 65004) => {
                Ok(ActionResult::AlreadyApplied)
            }
            (Action::Report { .. }, 0) => report_result(response.data).map(|()| ActionResult::Applied),
            (_, 0) => Ok(ActionResult::Applied),
            (_, code) => Err(api_error(code, response.message)),
        }
    }

    fn danmaku_vip(&self, session: &Session, buvid: Option<&Buvid>) -> Result<bool, RequestError> {
        let response: Envelope<Vip> = self
            .transport
            .get(format!("{API}/x/web-interface/nav"))
            .no_redirect()
            .header(header::COOKIE, session.cookie_header(buvid))
            .header(header::REFERER, SITE)
            .header(header::ACCEPT, "application/json")
            .call()
            .map_err(http_error)?
            .read_json()
            .map_err(http_error)?;
        let vip = required_data(response)?;
        if !vip.is_login {
            return Err(api_error(-101, None));
        }
        vip.vip_status.map(|status| status == 1).ok_or_else(invalid_data)
    }

    fn danmaku_mask(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Option<Track>, RequestError> {
        let referer = format!("{SITE}video/{bvid}/");
        let info = self.play_info(bvid, cid, &referer, cookie, None)?;
        let Some(mask) = info.dm_mask else {
            return Ok(None);
        };
        let mask: WireMask = serde_json::from_str(mask.get()).map_err(|_| invalid_data())?;
        if mask.mask_url.is_empty() {
            return Ok(None);
        }
        let url = image_url(&mask.mask_url)
            .filter(|url| {
                url.port().is_none()
                    && url.path().ends_with(".webmask")
                    && url.host_str().is_some_and(|host| {
                        host.ends_with(".bilivideo.com") || host.ends_with(".hdslb.com")
                    })
            })
            .ok_or_else(invalid_data)?;
        let fps = NonZeroU32::new(mask.fps)
            .filter(|_| mask.cid == cid.get())
            .ok_or_else(invalid_data)?;
        let data = self
            .transport
            .get(url)
            .limit(MASK_FILE_LIMIT)
            .no_redirect()
            .header(header::REFERER, referer)
            .call()
            .map_err(http_error)?
            .read_bytes(MASK_FILE_LIMIT)
            .map_err(http_error)?;
        mask::parse_track(data, fps).map(Some).ok_or_else(invalid_data)
    }

    fn decode_danmaku_segment(&self, bytes: &[u8]) -> Result<Segment, RequestError> {
        decode_segment(bytes).map_err(|_| invalid_data())
    }
}

impl Api {
    fn danmaku_get(
        &self,
        endpoint: &str,
        bvid: &Bvid,
        query: &[(&str, &str)],
        cookie: Option<&HeaderValue>,
    ) -> Result<Response, RequestError> {
        let mut request = self
            .transport
            .get(format!("{API}{endpoint}"))
            .no_redirect()
            .query_pairs(query.iter().copied())
            .header(header::REFERER, format!("{SITE}video/{bvid}/"));
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        request.call().map_err(http_error)
    }

    fn danmaku_post<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        bvid: &Bvid,
        mut fields: Vec<(&str, String)>,
        session: &Session,
        buvid: Option<&Buvid>,
    ) -> Result<Envelope<T>, RequestError> {
        let csrf = session
            .csrf()
            .ok_or_else(|| RequestError::Unavailable("当前登录缺少 CSRF 凭据，请重新登录。".into()))?;
        fields.push(("csrf", csrf.into()));
        let mut response = self
            .transport
            .post(format!("{API}{endpoint}"))
            .header(header::COOKIE, session.cookie_header(buvid))
            .header(header::ORIGIN, SITE.trim_end_matches('/'))
            .header(header::REFERER, format!("{SITE}video/{bvid}/"))
            .header(header::ACCEPT, "application/json")
            .send_form(fields)
            .map_err(http_error)?;
        response.read_json().map_err(http_error)
    }
}

#[derive(Deserialize)]
struct Sent {
    dmid: Option<NonZeroU64>,
    dmid_str: Option<String>,
    animation: Option<Value>,
}

impl Sent {
    fn into_sent(self) -> Result<SentDanmaku, RequestError> {
        let id = self
            .dmid
            .or_else(|| self.dmid_str?.parse().ok())
            .ok_or_else(invalid_data)?;
        let animation = match self.animation {
            Some(Value::String(raw)) => serde_json::from_str(&raw).ok(),
            Some(value) => serde_json::from_value(value).ok(),
            None => None,
        };
        Ok(SentDanmaku {
            id,
            picture: animation.and_then(Animation::picture),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vip {
    is_login: bool,
    vip_status: Option<u8>,
}

fn danmaku_bytes(response: &mut Response) -> Result<Vec<u8>, RequestError> {
    if !response.status().is_success() {
        return Err(http_error(HttpError::StatusCode(response.status().as_u16())));
    }
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with("application/json"))
    {
        let data: Envelope<Value> = response.read_json().map_err(http_error)?;
        return Err(if data.code == 0 {
            invalid_data()
        } else {
            api_error(data.code, data.message)
        });
    }
    response.read_bytes(4 * 1024 * 1024).map_err(http_error)
}

fn required_data<T>(response: Envelope<T>) -> Result<T, RequestError> {
    if response.code != 0 {
        return Err(api_error(response.code, response.message));
    }
    response.data.ok_or_else(invalid_data)
}

fn invalid_data() -> RequestError {
    RequestError::InvalidResponse("哔哩哔哩返回的数据不完整或格式有误。".into())
}

fn report_result(data: Option<Value>) -> Result<(), RequestError> {
    match data.and_then(|data| data["block"].as_i64()) {
        None | Some(0) => Ok(()),
        Some(-1) => Err(RequestError::Unavailable("请先激活账号。".into())),
        Some(-2) => Err(RequestError::Unavailable("哔哩哔哩拒绝了举报请求。".into())),
        Some(-3) => Err(RequestError::Unavailable("当前账号已被禁言。".into())),
        Some(-4) => Err(RequestError::Retryable("举报操作过于频繁，请稍后重试。".into())),
        Some(-5) => Err(RequestError::Unavailable("已经举报过这条弹幕。".into())),
        Some(code) => Err(RequestError::Retryable(format!("举报失败（{code}）。"))),
    }
}

fn decode_index(bytes: &[u8]) -> Result<Index, prost::DecodeError> {
    let index = WireIndex::decode(bytes)?;
    Ok(Index {
        segments: index
            .config
            .and_then(|config| u64::try_from(config.segments).ok())
            .unwrap_or_default(),
        closed: index.state == 1,
        expressions: index
            .expressions
            .into_iter()
            .flat_map(|group| group.data)
            .filter_map(WireExpression::into_expression)
            .collect(),
    })
}

pub(super) fn decode_segment(bytes: &[u8]) -> Result<Segment, prost::DecodeError> {
    let segment = WireSegment::decode(bytes)?;
    let mut comments: Vec<_> = segment
        .comments
        .into_iter()
        .enumerate()
        .filter_map(|(order, comment)| comment.into_comment(order))
        .collect();
    comments.sort_by_key(|comment| comment.position);

    Ok(Segment { closed: segment.state == 1, comments })
}

#[derive(Message)]
struct WireIndex {
    #[prost(int32, tag = "1")]
    state: i32,
    #[prost(message, optional, tag = "4")]
    config: Option<WireIndexConfig>,
    #[prost(message, repeated, tag = "12")]
    expressions: Vec<WireExpressions>,
}

#[derive(Message)]
struct WireExpressions {
    #[prost(message, repeated, tag = "1")]
    data: Vec<WireExpression>,
}

#[derive(Message)]
struct WireExpression {
    #[prost(string, repeated, tag = "1")]
    keywords: Vec<String>,
    #[prost(string, tag = "2")]
    url: String,
    #[prost(message, repeated, tag = "3")]
    periods: Vec<WirePeriod>,
}

#[derive(Message)]
struct WirePeriod {
    #[prost(int64, tag = "1")]
    start: i64,
    #[prost(int64, tag = "2")]
    end: i64,
}

impl WireExpression {
    fn into_expression(self) -> Option<Expression> {
        let url = picture_url(&self.url)?;
        let keywords: Vec<_> = self.keywords.into_iter().filter(|key| !key.trim().is_empty()).collect();
        let periods: Vec<_> = self
            .periods
            .into_iter()
            .filter_map(|period| {
                if period.end == -1 {
                    return Some(Duration::ZERO..=Duration::MAX);
                }
                let start = Duration::from_millis(period.start.try_into().ok()?);
                let end = Duration::from_millis(period.end.try_into().ok()?);
                (start <= end).then_some(start..=end)
            })
            .collect();
        (!keywords.is_empty() && !periods.is_empty()).then_some(Expression { keywords, url, periods })
    }
}

pub(super) fn picture_url(resource: &str) -> Option<url::Url> {
    let url = if resource.starts_with("//") || resource.contains("://") {
        image_url(resource)?
    } else {
        image_url(&format!("https://{resource}"))?
    };
    (app_core::bili_image_host(&url) && url.port().is_none()).then_some(url)
}

#[derive(Deserialize)]
struct Animation {
    id: u32,
    resource: String,
}

impl Animation {
    fn picture(self) -> Option<Arc<Picture>> {
        let url = picture_url(&self.resource)?;
        Some(Arc::new(match self.id {
            20004 => Picture::Replace(url),
            20005 => Picture::Prefix(url),
            20006 => Picture::Suffix(url),
            _ => return None,
        }))
    }
}

#[derive(Message)]
struct WireIndexConfig {
    #[prost(int64, tag = "2")]
    segments: i64,
}

#[derive(Message)]
struct WireSegment {
    #[prost(message, repeated, tag = "1")]
    comments: Vec<WireDanmaku>,
    #[prost(int32, tag = "2")]
    state: i32,
}

#[derive(Message)]
struct WireDanmaku {
    #[prost(int64, tag = "1")]
    id: i64,
    #[prost(int32, tag = "2")]
    progress: i32,
    #[prost(int32, tag = "3")]
    mode: i32,
    #[prost(int32, tag = "4")]
    font_size: i32,
    #[prost(uint32, optional, tag = "5")]
    color: Option<u32>,
    #[prost(string, tag = "6")]
    user_hash: String,
    #[prost(string, tag = "7")]
    text: String,
    #[prost(int32, tag = "9")]
    weight: i32,
    #[prost(string, tag = "12")]
    id_str: String,
    #[prost(int64, tag = "15")]
    likes: i64,
    #[prost(string, tag = "22")]
    animation: String,
    #[prost(int32, tag = "24")]
    colorful: i32,
}

#[cfg(feature = "memory-soak")]
pub(super) fn sample_index() -> Vec<u8> {
    WireIndex {
        config: Some(WireIndexConfig { segments: 1 }),
        ..Default::default()
    }
    .encode_to_vec()
}

#[cfg(feature = "memory-soak")]
pub(super) fn sample_segment(cid: u64) -> Vec<u8> {
    let comments = (1..=100)
        .map(|i| WireDanmaku {
            id: i64::from(i),
            progress: i * 25,
            mode: 1,
            font_size: 25,
            text: format!("弹幕 {cid} / {i}"),
            weight: 10,
            ..Default::default()
        })
        .collect();
    WireSegment { comments, state: 0 }.encode_to_vec()
}

impl WireDanmaku {
    fn into_comment(self, order: usize) -> Option<Danmaku> {
        let id = u64::try_from(self.id)
            .ok()
            .and_then(NonZeroU64::new)
            .or_else(|| self.id_str.parse().ok())?;
        let position = Duration::from_millis(u64::try_from(self.progress).ok()?);
        let color = self.color.unwrap_or(MAX_RGB);
        if color > MAX_RGB {
            return None;
        }

        let mode = match self.mode {
            1..=3 => Mode::Scroll,
            4 => Mode::Bottom,
            5 => Mode::Top,
            6 => Mode::Reverse,
            7 => Mode::Advanced,
            mode => Mode::Other(mode),
        };
        let picture = match mode {
            Mode::Scroll | Mode::Bottom | Mode::Top | Mode::Reverse if !self.animation.is_empty() => {
                serde_json::from_str(&self.animation).ok().and_then(Animation::picture)
            }
            _ => None,
        };
        if self.text.trim().is_empty() && !matches!(picture.as_deref(), Some(Picture::Replace(_))) {
            return None;
        }
        let advanced = (mode == Mode::Advanced)
            .then(|| {
                parse_advanced(&self.text, Layer { segment: segment_index(position), order })
                    .map(Arc::new)
            })
            .flatten();
        Some(Danmaku {
            id,
            position,
            mode,
            font_size: u32::try_from(self.font_size).ok().and_then(NonZeroU32::new),
            color,
            colorful: self.colorful == VIP_COLOR,
            likes: u64::try_from(self.likes).unwrap_or_default(),
            user_hash: u32::from_str_radix(&self.user_hash, 16).ok().map(UserHash::new),
            text: self.text,
            picture,
            advanced,
            weight: self.weight,
        })
    }
}

#[cfg(test)]
mod tests;
