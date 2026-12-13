use app_core::comments::Comments;
use app_core::dynamics::AlbumId;
pub(super) use app_core::messages::*;

mod inbox;
mod notice;
mod rpc;
mod settings;

use std::{
    num::NonZeroU64,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use reqwest::{
    blocking::multipart::{Form, Part},
    header::{self, HeaderValue},
};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::{Value, json};

use super::{
    API, Api, Envelope, RequestError,
    accounts::{Account, Buvid, Session},
    http_error, image_url,
    space::SpaceClient,
};

const VC: &str = "https://api.vc.bilibili.com";
const MESSAGES: &str = "https://message.bilibili.com";
const REFERER: &str = "https://message.bilibili.com/";
const WEB: [(&str, &str); 2] = [("build", "0"), ("mobi_app", "web")];
const TEXT: i32 = 1;
const IMAGE: i32 = 2;
const RECALL: i32 = 5;
const CUSTOM_FACE: i32 = 6;
const SHARE: i32 = 7;
const COMMON_SHARE: i32 = 14;
const ALBUM_SHARE: u64 = 2;

#[derive(Clone)]
pub struct MessagesClient {
    api: Api,
    session: Session,
    cookie: HeaderValue,
    buvid: Option<Buvid>,
    space: SpaceClient,
}

impl MessagesClient {
    fn new(api: Api, session: Session, buvid: Option<Buvid>) -> Self {
        let cookie = session.cookie_header(buvid.as_ref());
        let space = SpaceClient::new(api.clone(), Some(session.clone()), buvid.clone());
        Self { api, session, cookie, buvid, space }
    }

    fn csrf(&self) -> Result<&str, RequestError> {
        self.session
            .csrf()
            .ok_or_else(|| RequestError::SignIn("当前登录缺少操作凭据，请重新登录。".into()))
    }

    fn get<T: DeserializeOwned>(
        &self,
        base: &str,
        path: &str,
        fields: impl IntoIterator<Item = (&'static str, String)>,
        signed: bool,
    ) -> Result<T, RequestError> {
        self.get_envelope(base, path, fields, signed)?.into_data()
    }

    fn get_envelope<T: DeserializeOwned>(
        &self,
        base: &str,
        path: &str,
        fields: impl IntoIterator<Item = (&'static str, String)>,
        signed: bool,
    ) -> Result<Envelope<T>, RequestError> {
        let request = self
            .api
            .transport
            .get(format!("{base}{path}"))
            .no_redirect()
            .header(header::ACCEPT, "application/json")
            .header(header::REFERER, REFERER)
            .header(header::COOKIE, &self.cookie);
        let response = if signed {
            request
                .query_pairs(self.api.sign_wbi_query(fields, Some(&self.cookie))?)
                .call()
        } else {
            request.query_pairs(fields).call()
        };
        Envelope::read(response.map_err(http_error)?)
    }

    fn post(
        &self,
        base: &str,
        path: &str,
        fields: impl IntoIterator<Item = (&'static str, String)>,
        sign: bool,
    ) -> Result<(), RequestError> {
        let csrf = self.csrf()?;
        let fields = fields
            .into_iter()
            .chain([("csrf", csrf.to_owned()), ("csrf_token", csrf.to_owned())]);
        let request = self
            .api
            .transport
            .post(format!("{base}{path}"))
            .header(header::ACCEPT, "application/json")
            .header(header::ORIGIN, MESSAGES)
            .header(header::REFERER, REFERER)
            .header(header::COOKIE, &self.cookie);
        let response = if sign {
            request.send_form(self.api.sign_wbi_query(fields, Some(&self.cookie))?)
        } else {
            request.send_form(fields)
        };
        Envelope::<IgnoredAny>::read(response.map_err(http_error)?)?
            .checked()
            .map(drop)
    }

    fn post_json(
        &self,
        base: &str,
        path: &str,
        fields: impl IntoIterator<Item = (&'static str, String)>,
        value: Value,
    ) -> Result<(), RequestError> {
        let response = self
            .api
            .transport
            .post(format!("{base}{path}"))
            .header(header::ACCEPT, "application/json")
            .header(header::ORIGIN, MESSAGES)
            .header(header::REFERER, REFERER)
            .header(header::COOKIE, &self.cookie)
            .query_pairs(fields)
            .send_json(value)
            .map_err(http_error)?;
        Envelope::<IgnoredAny>::read(response)?.checked().map(drop)
    }

    fn send_wire(&self, id: ConversationId, kind: i32, content: String) -> Result<(), RequestError> {
        let csrf = self.csrf()?;
        let device = uuid::Uuid::new_v4().to_string();
        let sender = self.owner().to_string();
        let receiver = id.uid().to_string();
        let query = self.api.sign_wbi_query(
            [
                ("w_sender_uid", sender.clone()),
                ("w_receiver_id", receiver.clone()),
                ("w_dev_id", device.clone()),
                ("statistics", r#"{"appId":100}"#.into()),
            ],
            Some(&self.cookie),
        )?;
        let response = self
            .api
            .transport
            .post(format!("{VC}/web_im/v1/web_im/send_msg"))
            .header(header::ACCEPT, "application/json")
            .header(header::ORIGIN, MESSAGES)
            .header(header::REFERER, REFERER)
            .header(header::COOKIE, &self.cookie)
            .query_pairs(query)
            .send_form(web_fields().chain([
                ("msg[sender_uid]", sender),
                ("msg[receiver_id]", receiver),
                ("msg[receiver_type]", session_type(id).to_string()),
                ("msg[msg_type]", kind.to_string()),
                ("msg[msg_status]", "0".into()),
                ("msg[dev_id]", device),
                ("msg[timestamp]", timestamp().to_string()),
                ("msg[new_face_version]", "1".into()),
                ("msg[content]", content),
                ("from_firework", "0".into()),
                ("csrf", csrf.to_owned()),
                ("csrf_token", csrf.to_owned()),
            ]))
            .map_err(http_error)?;
        #[derive(Deserialize)]
        struct Sent {
            #[serde(rename = "msg_key")]
            _key: IgnoredAny,
        }
        if kind == RECALL {
            Envelope::<IgnoredAny>::read(response)?.checked().map(drop)
        } else {
            Envelope::<Sent>::read(response)?.into_data().map(drop)
        }
    }

    fn upload(&self, path: &Path) -> Result<Value, RequestError> {
        #[derive(Deserialize)]
        struct Uploaded {
            image_url: String,
            image_width: u32,
            image_height: u32,
            img_size: Option<f64>,
        }
        let kind = match image::ImageFormat::from_path(path) {
            Ok(image::ImageFormat::Png) => "png",
            Ok(image::ImageFormat::Jpeg) => "jpeg",
            Ok(image::ImageFormat::WebP) => "webp",
            Ok(image::ImageFormat::Gif) => "gif",
            _ => return Err(unavailable("请选择 PNG、JPEG、WebP 或 GIF 图片。")),
        };
        let part = Part::file(path)
            .map_err(|_| unavailable("无法打开要发送的图片。"))?
            .file_name(format!("image.{kind}"))
            .mime_str(&format!("image/{kind}"))
            .map_err(|error| http_error(error.into()))?;
        let body = Form::new()
            .text("biz", "im")
            .text("csrf", self.csrf()?.to_owned())
            .part("file_up", part);
        let response = self
            .api
            .transport
            .post(format!("{API}/x/dynamic/feed/draw/upload_bfs"))
            .header(header::COOKIE, &self.cookie)
            .header(header::ORIGIN, MESSAGES)
            .header(header::REFERER, REFERER)
            .header(header::ACCEPT, "application/json")
            .send_multipart(body)
            .map_err(http_error)?;
        let img: Uploaded = Envelope::read(response)?.into_data()?;
        Ok(json!({
            "url": img.image_url, "width": img.image_width, "height": img.image_height,
            "size": img.img_size, "imageType": kind, "original": 1,
        }))
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(untagged)]
enum Flag {
    Boolean(bool),
    Number(i64),
    #[default]
    Missing,
}

impl Flag {
    fn enabled(self) -> bool {
        match self {
            Self::Boolean(value) => value,
            Self::Number(value) => value != 0,
            Self::Missing => false,
        }
    }
}

#[derive(Clone, Deserialize)]
struct WireMessage {
    #[serde(default, deserialize_with = "wire_number")]
    sender_uid: Option<u64>,
    #[serde(default, deserialize_with = "wire_number")]
    msg_key: Option<u64>,
    #[serde(default, deserialize_with = "wire_number")]
    msg_seqno: Option<u64>,
    #[serde(default)]
    msg_type: i32,
    #[serde(default)]
    msg_status: i32,
    #[serde(default)]
    content: String,
    #[serde(default)]
    timestamp: u64,
}

impl WireMessage {
    fn into_message(self, conversation: ConversationId, owner: NonZeroU64) -> Message {
        Message {
            sender: self.sender_uid.and_then(NonZeroU64::new),
            timestamp: self.timestamp,
            body: self.body(),
            conversation,
            owner,
            key: self.msg_key.and_then(NonZeroU64::new),
        }
    }

    fn body(&self) -> MessageBody {
        message_body(self.msg_type, self.msg_status, &self.content)
    }
}

fn message_body(kind: i32, status: i32, raw: &str) -> MessageBody {
    if status == 1 || matches!(kind, RECALL | 8) {
        return MessageBody::Recalled;
    }
    let Ok(content) = serde_json::from_str::<Value>(raw) else {
        return MessageBody::Unsupported;
    };
    match kind {
        TEXT | 15 => value_text(&content, &["content"])
            .map(MessageBody::Text)
            .unwrap_or(MessageBody::Unsupported),
        IMAGE | CUSTOM_FACE => image(&content, &["url"])
            .map(|url| MessageBody::Image {
                url,
                width: number(&content["width"])
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or_default(),
                height: number(&content["height"])
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or_default(),
            })
            .unwrap_or(MessageBody::Unsupported),
        10 => service_notice(&content),
        4 | SHARE | 9 | 11..=COMMON_SHARE | 16 => message_card(kind, &content),
        18 => system_message(content),
        _ => MessageBody::Unsupported,
    }
}

fn system_message(mut content: Value) -> MessageBody {
    if let Some(inner) = content.get_mut("content") {
        content = inner.take();
    }
    let items = match content {
        Value::Array(items) => items,
        Value::String(encoded) => {
            let Ok(items) = serde_json::from_str::<Vec<Value>>(&encoded) else {
                return MessageBody::Unsupported;
            };
            items
        }
        _ => return MessageBody::Unsupported,
    };
    let parts: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let text = item["text"].as_str()?.to_owned();
            Some(notice::segment(text, item["jump_url"].as_str()))
        })
        .collect();
    if parts.iter().all(|part| part.text().trim().is_empty()) {
        MessageBody::Unsupported
    } else {
        MessageBody::System(parts)
    }
}

fn service_notice(content: &Value) -> MessageBody {
    let title = value_text(content, &["title"]).unwrap_or_default();
    let text = value_text(content, &["text", "content"]).unwrap_or_default();
    let details: Vec<_> = content["modules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let title = value_text(item, &["title"]).unwrap_or_default();
            let detail = value_text(item, &["detail"]).unwrap_or_default();
            (!title.is_empty() || !detail.is_empty()).then_some((title, detail))
        })
        .collect();
    let mut actions = Vec::new();
    let mut unavailable = false;
    for suffix in ["", "_2", "_3"] {
        let config = &content[format!("jump_uri{suffix}_config")];
        let mut links = [
            &config["web_uri"],
            &config["all_uri"],
            &content[format!("jump_uri{suffix}")],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .peekable();
        if links.peek().is_none() {
            unavailable |= value_text(config, &["android_uri", "iphone_uri", "ipad_uri"]).is_some();
            continue;
        }
        let Some(target) = links.find_map(MessageTarget::parse) else {
            unavailable = true;
            continue;
        };
        let label = value_text(config, &["text"])
            .or_else(|| value_text(content, &[&format!("jump_text{suffix}")]))
            .unwrap_or_else(|| "查看详情".into());
        actions.push(MessageAction { label, target });
    }
    if title.is_empty() && text.is_empty() && details.is_empty() && actions.is_empty() {
        return MessageBody::Unsupported;
    }
    MessageBody::Service(ServiceNotice { title, text, details, actions, unavailable })
}

fn message_card(kind: i32, content: &Value) -> MessageBody {
    let id = content
        .get("id")
        .or_else(|| content.get("rid"))
        .or_else(|| content.get("sourceID"))
        .and_then(number);
    let target = ["url", "jump_url", "jumpUrl", "uri", "jump_uri"]
        .into_iter()
        .filter_map(|key| content[key].as_str())
        .find_map(MessageTarget::parse)
        .or_else(|| {
            if kind == 11
                && let Some(bvid) = value_text(content, &["bvid"])
            {
                let bvid = super::links::Bvid::parse(&bvid)?;
                return MessageTarget::parse(&format!("https://www.bilibili.com/video/{bvid}"));
            }
            let pattern = match (kind, number(&content["source"]), content["source"].as_str()) {
                (SHARE, Some(ALBUM_SHARE), _) => {
                    return MessageTarget::parse(AlbumId(NonZeroU64::new(id?)?).url().as_str());
                }
                (11, _, _) | (_, Some(5), _) => "https://www.bilibili.com/video/av",
                (12, _, _) | (_, Some(6), _) => "https://www.bilibili.com/read/cv",
                (_, Some(7), _) => "https://www.bilibili.com/bangumi/play/ss",
                (_, Some(11), _) => "https://t.bilibili.com/",
                (_, Some(16), _) => "https://www.bilibili.com/bangumi/play/ep",
                (_, Some(4), _) | (_, _, Some("直播")) => "https://live.bilibili.com/",
                _ => return None,
            };
            MessageTarget::parse(&format!("{pattern}{}", NonZeroU64::new(id?)?))
        });
    let title = value_text(content, &["title", "headline", "name"]).unwrap_or_default();
    let expired = content["expired"].as_bool().unwrap_or_default()
        || (kind == 11 && number(&content["times"]) == Some(0))
        || title.contains("内容已失效")
        || title.contains("内容已删除");
    MessageBody::Card {
        title: if title.is_empty() {
            if expired {
                "内容已失效"
            } else {
                "内容卡片"
            }
            .into()
        } else {
            title
        },
        description: value_text(content, &["desc", "description", "content", "source_desc", "author"])
            .unwrap_or_default(),
        cover: image(content, &["thumb", "cover", "pic", "image"]).or_else(|| {
            content["image_urls"]
                .as_array()?
                .first()?
                .as_str()
                .and_then(image_url)
                .map(Into::into)
        }),
        target: if expired { None } else { target },
        expired,
    }
}

fn web_fields() -> impl Iterator<Item = (&'static str, String)> {
    WEB.into_iter().map(|(name, value)| (name, value.into()))
}

fn wire_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Value::deserialize(deserializer).map(|value| number(&value))
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn value_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| value[*key].as_str())
        .find(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

fn image(value: &Value, keys: &[&str]) -> Option<String> {
    value_text(value, keys).and_then(|url| image_url(&url)).map(Into::into)
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default()
}

fn unavailable(message: &str) -> RequestError {
    RequestError::Unavailable(message.into())
}

fn session_type(id: ConversationId) -> u8 {
    if !id.is_direct() { 2 } else { 1 }
}

fn conversation_query(id: ConversationId) -> [(&'static str, String); 2] {
    [
        ("talker_id", id.uid().to_string()),
        ("session_type", session_type(id).to_string()),
    ]
}

fn share_fields(card: ShareCard) -> Result<(i32, Value), RequestError> {
    let from_url = || {
        url::Url::parse(&card.url)
            .ok()
            .and_then(|url| {
                url.path()
                    .split('/')
                    .rfind(|part| !part.is_empty())?
                    .parse::<NonZeroU64>()
                    .ok()
            })
            .ok_or_else(|| unavailable("分享链接缺少内容编号。"))
    };
    let (id, source) = match card.source {
        ShareSource::Video(id) => (id, 5),
        ShareSource::Season(id) => (id, 16),
        ShareSource::Dynamic => (from_url()?, 11),
        ShareSource::Article(id) => (id, 6),
        ShareSource::Album { id, author } => {
            let mut content = json!({
                "id": id.0.to_string(),
                "title": card.title,
                "headline": "",
                "source": ALBUM_SHARE,
                "author": author.name,
                "author_id": author.id.to_string(),
            });
            if let Some(cover) = card.cover {
                content["thumb"] = json!(cover);
            }
            return Ok((SHARE, content));
        }
        ShareSource::Live => {
            return Ok((
                COMMON_SHARE,
                json!({
                    "sourceID": from_url()?.to_string(), "source": "直播",
                    "title": card.title, "desc": card.description,
                    "cover": card.cover.unwrap_or_default(), "url": card.url,
                }),
            ));
        }
    };
    Ok((
        SHARE,
        json!({
            "id": id.to_string(), "source": source,
            "title": card.title, "headline": card.title, "desc": card.description,
            "thumb": card.cover.unwrap_or_default(), "url": card.url,
        }),
    ))
}

impl MessagesSession for MessagesClient {
    fn emotes(&self) -> Result<Vec<super::comments::Emote>, RequestError> {
        self.api.comment_emotes(Some(&self.cookie))
    }

    fn owner(&self) -> NonZeroU64 {
        self.account().mid
    }

    fn account(&self) -> &Account {
        self.session.account()
    }

    fn history(
        &self,
        id: ConversationId,
        before: Option<&HistoryCursor>,
    ) -> Result<History, RequestError> {
        #[derive(Deserialize)]
        struct Page {
            messages: Option<Vec<WireMessage>>,
            e_infos: Option<Vec<Value>>,
            #[serde(default)]
            has_more: Flag,
        }
        let owner = self.owner();
        if before.is_some_and(|cursor| cursor.id != id || cursor.owner != owner) {
            return Err(unavailable("这条分页记录属于其他会话。"));
        }
        let page: Page = self.get(
            VC,
            "/svr_sync/v1/svr_sync/fetch_session_msgs",
            conversation_query(id)
                .into_iter()
                .chain(web_fields())
                .chain([
                    ("size", "20".into()),
                    ("sender_device_id", "1".into()),
                    ("web_location", "333.1296".into()),
                ])
                .chain(before.map(|c| ("end_seqno", c.sequence.to_string()))),
            true,
        )?;
        let mut messages = page.messages.unwrap_or_default();
        let sequences = messages
            .iter()
            .filter_map(|msg| msg.msg_seqno.and_then(NonZeroU64::new));
        let next = page
            .has_more
            .enabled()
            .then(|| sequences.clone().min())
            .flatten()
            .filter(|seq| before.is_none_or(|before| *seq < before.sequence))
            .map(|sequence| HistoryCursor { id, owner, sequence });
        let receipt = before
            .is_none()
            .then(|| sequences.max())
            .flatten()
            .map(|sequence| ReadReceipt { id, owner, sequence });
        messages.sort_by_key(|message| (message.timestamp, message.msg_seqno));
        let messages: Vec<_> = messages
            .into_iter()
            .filter(|msg| msg.msg_type != RECALL)
            .map(|msg| msg.into_message(id, owner))
            .collect();
        Ok(History {
            receipt: receipt.filter(|_| !messages.is_empty()),
            messages,
            emotes: page
                .e_infos
                .into_iter()
                .flatten()
                .filter_map(|emote| {
                    Some((value_text(&emote, &["text"])?, image(&emote, &["url", "gif_url"])?))
                })
                .collect(),
            next,
        })
    }

    fn send(&self, id: ConversationId, message: Outgoing) -> Result<(), RequestError> {
        let message = match message {
            Outgoing::Share(card) if matches!(card.source, ShareSource::Album { .. }) => {
                let (kind, content) = share_fields(card)?;
                return self.send_album_share(id, kind, content.to_string());
            }
            message => message,
        };
        self.csrf()?;
        let (kind, content) = match message {
            Outgoing::Text(text) => {
                if text.trim().is_empty() {
                    return Err(unavailable("请输入私信内容。"));
                }
                (TEXT, json!({ "content": text }))
            }
            Outgoing::Image(path) => (IMAGE, self.upload(&path)?),
            Outgoing::Share(card) => share_fields(card)?,
        };
        self.send_wire(id, kind, content.to_string())
    }

    fn recall(&self, id: ConversationId, message: &Message) -> Result<(), RequestError> {
        let key = message
            .recall_key(self.owner())
            .filter(|_| message.conversation == id)
            .ok_or_else(|| unavailable("这条私信已无法撤回。"))?;
        self.send_wire(id, RECALL, key.to_string())
    }

    fn assistant_messages(
        &self,
        cursor: Option<&AssistantCursor>,
    ) -> Result<AssistantPage, RequestError> {
        self.fetch_assistant(cursor)
    }

    fn unread(&self) -> Result<UnreadCounts, RequestError> {
        Self::unread(self)
    }

    fn notifications(
        &self,
        kind: NoticeKind,
        cursor: Option<&NoticeCursor>,
    ) -> Result<NoticePage, RequestError> {
        Self::notifications(self, kind, cursor)
    }

    fn mark_notice_read(&self, notice: &Notification) -> Result<(), RequestError> {
        Self::mark_notice_read(self, notice)
    }

    fn delete_notification(&self, notice: &Notification) -> Result<(), RequestError> {
        Self::delete_notification(self, notice)
    }

    fn set_like_muted(&self, notice: &Notification, muted: bool) -> Result<(), RequestError> {
        Self::set_like_muted(self, notice, muted)
    }

    fn like_details(
        &self,
        notice: &Notification,
        cursor: Option<&LikeCursor>,
    ) -> Result<LikePage, RequestError> {
        Self::like_details(self, notice, cursor)
    }

    fn chat_settings(&self, id: ConversationId) -> Result<ChatSettings, RequestError> {
        Self::chat_settings(self, id)
    }

    fn set_muted(&self, id: ConversationId, muted: bool) -> Result<(), RequestError> {
        Self::set_muted(self, id, muted)
    }

    fn set_push(&self, id: ConversationId, enabled: bool) -> Result<(), RequestError> {
        Self::set_push(self, id, enabled)
    }

    fn set_blocked(&self, id: ConversationId, blocked: bool) -> Result<(), RequestError> {
        Self::set_blocked(self, id, blocked)
    }

    fn report(
        &self,
        id: ConversationId,
        message: Option<&Message>,
        reason: ReportReason,
        description: &str,
    ) -> Result<(), RequestError> {
        Self::report(self, id, message, reason, description)
    }

    fn settings(&self) -> Result<Vec<MessagePreference>, RequestError> {
        Self::settings(self)
    }

    fn set_setting(&self, preference: MessagePreference) -> Result<(), RequestError> {
        Self::set_setting(self, preference)
    }

    fn keywords(&self) -> Result<MessageKeywords, RequestError> {
        Self::keywords(self)
    }

    fn add_keyword(&self, keyword: &str) -> Result<(), RequestError> {
        Self::add_keyword(self, keyword)
    }

    fn delete_keyword(&self, keyword: &str) -> Result<(), RequestError> {
        Self::delete_keyword(self, keyword)
    }

    fn inbox(&self, group: SessionGroup, cursor: Option<&InboxCursor>) -> Result<Inbox, RequestError> {
        Self::inbox(self, group, cursor)
    }

    fn mark_read(&self, id: ConversationId) -> Result<(), RequestError> {
        Self::mark_read(self, id)
    }

    fn mark_history_read(&self, receipt: ReadReceipt) -> Result<(), RequestError> {
        Self::mark_history_read(self, receipt)
    }

    fn conversation_unread(&self, id: ConversationId) -> Result<u64, RequestError> {
        Self::conversation_unread(self, id)
    }

    fn mark_all_read(&self, group: SessionGroup) -> Result<(), RequestError> {
        Self::mark_all_read(self, group)
    }

    fn clear_inbox(&self, group: SessionGroup) -> Result<(), RequestError> {
        Self::clear_inbox(self, group)
    }

    fn set_pinned(&self, id: ConversationId, pinned: bool) -> Result<(), RequestError> {
        Self::set_pinned(self, id, pinned)
    }

    fn delete_conversation(&self, id: ConversationId) -> Result<(), RequestError> {
        Self::delete_conversation(self, id)
    }
}

impl app_core::Sessions for Api {
    fn messages(
        &self,
        session: Session,
        buvid: Option<app_core::accounts::Buvid>,
    ) -> app_core::messages::MessagesClient {
        std::sync::Arc::new(MessagesClient::new(self.clone(), session, buvid))
    }

    fn space(
        &self,
        session: Option<Session>,
        buvid: Option<app_core::accounts::Buvid>,
    ) -> app_core::space::SpaceClient {
        std::sync::Arc::new(SpaceClient::new(self.clone(), session, buvid))
    }

    fn own_space(
        &self,
        session: Session,
        buvid: Option<app_core::accounts::Buvid>,
    ) -> app_core::space::account::OwnSpace {
        let client = SpaceClient::new(self.clone(), Some(session), buvid);
        std::sync::Arc::new(super::space::account::OwnSpace::new(client))
    }

    fn live(
        &self,
        session: Option<&Session>,
        buvid: Option<&app_core::accounts::Buvid>,
    ) -> app_core::live_interaction::LiveClient {
        std::sync::Arc::new(super::live_interaction::LiveClient::new(self.clone(), session, buvid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::{dynamics::Person, links::LinkTarget};

    #[test]
    fn service_actions_resolve_each_slot_independently() {
        let body = message_body(10, 0, &json!({
            "title": "登录操作通知",
            "text": "账号有新的登录操作",
            "modules": [{"title":"设备", "detail":"桌面客户端"}, null, {}],
            "jump_uri_config": {"web_uri":"https://example.org/auth", "all_uri":"https://example.org/app", "text":"检查登录"},
            "jump_text":"备用",
            "jump_uri":"https://example.org/",
            "jump_uri_2_config":{"web_uri":"javascript:invalid", "all_uri":"bilibili://im/chat/personal/42?from=notice"},
            "jump_text_2":"联系",
            "jump_uri_3_config":{"all_uri":"bilibili://unsupported"},
            "jump_uri_3":"bilibili://video/123"
        }).to_string());
        let MessageBody::Service(notice) = body else {
            panic!()
        };
        assert_eq!(notice.title, "登录操作通知");
        assert_eq!(notice.text, "账号有新的登录操作");
        assert_eq!(notice.details, [("设备".into(), "桌面客户端".into())]);
        assert!(!notice.unavailable);
        assert_eq!(
            notice
                .actions
                .iter()
                .map(|action| action.label.as_str())
                .collect::<Vec<_>>(),
            ["检查登录", "联系", "查看详情"]
        );
        assert!(matches!(&notice.actions[0].target, MessageTarget::Web(url) if url.path() == "/auth"));
        assert_eq!(
            notice.actions[1].target,
            MessageTarget::Conversation(ConversationId::Direct(NonZeroU64::new(42).unwrap()))
        );
        assert!(matches!(
            notice.actions[2].target,
            MessageTarget::Content(LinkTarget::Video(_))
        ));
    }

    #[test]
    fn no_destination_is_distinct_from_an_invalid_action() {
        for (url, invalid) in [
            ("", false),
            ("bilibili://im/chat/personal/0", true),
            ("https://user@example.org/", true),
            ("file:///tmp/test", true),
        ] {
            let MessageBody::Service(notice) =
                service_notice(&json!({"text":"正文","jump_uri":url,"jump_text":"详情"}))
            else {
                panic!()
            };
            assert!(notice.actions.is_empty());
            assert_eq!(notice.text, "正文");
            assert_eq!(notice.unavailable, invalid);
        }
        assert!(matches!(
            message_card(9, &json!({"url":"javascript:invalid"})),
            MessageBody::Card { target: None, .. }
        ));
        assert!(matches!(
            message_card(9, &json!({"jump_uri":"bilibili://im/group/assistant"})),
            MessageBody::Card { target: Some(MessageTarget::FanGroupAssistant), .. }
        ));
    }

    #[test]
    fn private_system_prompts_decode_the_serialized_content_array() {
        let text = "对方主动回复或关注你前，最多发送1条消息";
        let parts = json!([{"text":text, "color_day":"#9499A0", "color_nig":"#9499A0"}]);
        for encoded in [parts.clone(), Value::String(parts.to_string())] {
            let raw = json!({"content":encoded}).to_string();
            let body = message_body(18, 0, &raw);
            assert!(matches!(body, MessageBody::System(_)));
            assert_eq!(body.preview(), text);
        }
        for invalid in ["{", "[]", "null", r#"[{"text":" "}]"#] {
            let raw = json!({"content":invalid}).to_string();
            assert!(matches!(message_body(18, 0, &raw), MessageBody::Unsupported));
        }
    }

    #[test]
    fn chat_system_text_preserves_links_and_recall_takes_precedence() {
        let raw = r#"[{"text":"进入 "},{"text":"助手","jump_url":"bilibili://im/group/assistant"},{"text":"帮助","jump_url":"bilibili://im/unknown"}]"#;
        let body = message_body(18, 0, raw);
        let MessageBody::System(parts) = &body else {
            panic!()
        };
        assert!(matches!(
            parts.as_slice(),
            [
                SystemNoticeSegment::Text(_),
                SystemNoticeSegment::Link { target: MessageTarget::FanGroupAssistant, .. },
                SystemNoticeSegment::Unavailable(_)
            ]
        ));
        assert_eq!(body.preview(), "进入 助手帮助");
        assert!(matches!(message_body(10, 1, raw), MessageBody::Recalled));
    }

    #[test]
    fn album_share_uses_the_album_id_and_opens_as_an_album() {
        let id = AlbumId(NonZeroU64::new(43).unwrap());
        let (kind, content) = share_fields(ShareCard {
            title: "图文标题".into(),
            description: String::new(),
            cover: Some("https://i0.hdslb.com/a.png".into()),
            url: "https://www.bilibili.com/opus/700".into(),
            source: ShareSource::Album {
                id,
                author: Person {
                    id: NonZeroU64::new(20).unwrap(),
                    name: "作者".into(),
                    avatar: None,
                },
            },
        })
        .unwrap();
        assert_eq!(kind, 7);
        assert_eq!(
            content,
            json!({
                "id": "43",
                "source": 2,
                "title": "图文标题",
                "headline": "",
                "thumb": "https://i0.hdslb.com/a.png",
                "author": "作者",
                "author_id": "20",
            })
        );

        let MessageBody::Card {
            target: Some(MessageTarget::Content(LinkTarget::Page(url))),
            ..
        } = message_card(kind, &content)
        else {
            panic!("expected a link to the album");
        };
        assert_eq!(url.as_str(), "https://t.bilibili.com/43?type=2");
        assert_eq!(app_core::comments::Source::from_url(&url), None);
    }
}
