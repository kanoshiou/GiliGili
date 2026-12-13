use app_core::messages::MessagesSession;
use app_core::messages::{
    LikeActor, LikeCursor, LikePage, NoticeActor, NoticeCursor, NoticeKind, NoticePage, NoticeSubject,
    Notification, SystemNoticeSegment, MessageTarget,
};

use std::{collections::HashSet, num::NonZeroU64, sync::LazyLock};

use chrono::{DateTime, Local};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    API, Flag, MESSAGES, MessagesClient, RequestError, UnreadCounts, VC, unavailable, web_fields,
    wire_number,
};
use crate::bilibili::{image_url, links::LinkTarget};

mod system;
pub(super) use system::segment;

const PAGE_SIZE: usize = 20;

impl MessagesClient {
    pub fn unread(&self) -> Result<UnreadCounts, RequestError> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct MessageCounts {
            follow_unread: u64,
            unfollow_unread: u64,
            unfollow_push_msg: u64,
            biz_msg_follow_unread: u64,
            biz_msg_unfollow_unread: u64,
            custom_unread: u64,
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct NoticeCounts {
            reply: u64,
            at: u64,
            like: u64,
            sys_msg: u64,
        }
        let messages: MessageCounts = self.get(
            VC,
            "/session_svr/v1/session_svr/single_unread",
            web_fields().chain([("unread_type", "0".into()), ("web_location", "333.1365".into())]),
            false,
        )?;
        let notice: NoticeCounts = self.get(
            API,
            "/x/msgfeed/unread",
            web_fields().chain([("web_location", "333.1365".into())]),
            false,
        )?;
        Ok(UnreadCounts {
            conversations: messages
                .follow_unread
                .saturating_add(messages.unfollow_unread)
                .saturating_add(messages.unfollow_push_msg)
                .saturating_add(messages.biz_msg_follow_unread)
                .saturating_add(messages.biz_msg_unfollow_unread)
                .saturating_add(messages.custom_unread),
            reply: notice.reply,
            mention: notice.at,
            like: notice.like,
            system: notice.sys_msg,
        })
    }

    pub fn notifications(
        &self,
        kind: NoticeKind,
        cursor: Option<&NoticeCursor>,
    ) -> Result<NoticePage, RequestError> {
        if cursor.is_some_and(|cursor| cursor.kind != kind || cursor.owner != self.owner()) {
            return Err(unavailable("这条分页记录属于其他通知列表。"));
        }
        if kind == NoticeKind::System {
            return self.system_notices(cursor);
        }
        let (path, time_field) = match kind {
            NoticeKind::Reply => ("/x/msgfeed/reply", "reply_time"),
            NoticeKind::Mention => ("/x/msgfeed/at", "at_time"),
            NoticeKind::Like => ("/x/msgfeed/like", "like_time"),
            NoticeKind::System => unreachable!(),
        };
        let fields = feed_fields()
            .chain(cursor.map(|cursor| ("id", cursor.id.to_string())))
            .chain(
                cursor
                    .and_then(|cursor| cursor.time)
                    .map(|time| (time_field, time.to_string())),
            );
        let page: WireFeed = if kind == NoticeKind::Like {
            #[derive(Deserialize)]
            struct Likes {
                latest: Option<WireFeed>,
                total: Option<WireFeed>,
            }
            let likes: Likes = self.get(API, path, fields, false)?;
            let mut total = likes.total.unwrap_or_default();
            if cursor.is_none()
                && let Some(latest) = likes.latest
            {
                let mut latest = latest.items.unwrap_or_default();
                latest.extend(total.items.take().unwrap_or_default());
                total.items = Some(latest);
            }
            total
        } else {
            self.get(API, path, fields, false)?
        };
        let mut seen = HashSet::new();
        let items = page
            .items
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.id.is_none_or(|id| seen.insert(id)))
            .map(|item| item.into_notice(kind, self.owner()))
            .collect();
        let next = page.cursor.filter(|cursor| !cursor.is_end).and_then(|server| {
            let id = server.id?;
            let time = server.time;
            cursor
                .is_none_or(|cursor| (cursor.id, cursor.time) != (id, time))
                .then(|| NoticeCursor { kind, owner: self.owner(), id, time })
        });
        Ok(NoticePage { items, next })
    }

    fn system_notices(&self, cursor: Option<&NoticeCursor>) -> Result<NoticePage, RequestError> {
        let items: Vec<SystemNotice> = self
            .get_envelope(
                MESSAGES,
                "/x/sys-msg/query_notify_list",
                web_fields()
                    .chain([
                        ("web_location", "333.40164".into()),
                        ("page_size", PAGE_SIZE.to_string()),
                    ])
                    .chain(cursor.map(|cursor| ("cursor", cursor.id.to_string()))),
                false,
            )?
            .checked()?
            .unwrap_or_default();
        let next = (items.len() >= PAGE_SIZE)
            .then(|| items.last()?.cursor)
            .flatten()
            .filter(|id| cursor.is_none_or(|cursor| cursor.id != *id))
            .map(|id| NoticeCursor {
                kind: NoticeKind::System,
                owner: self.owner(),
                id,
                time: None,
            });
        Ok(NoticePage {
            next,
            items: items.into_iter().map(|item| item.into_notice(self.owner())).collect(),
        })
    }

    pub fn mark_notice_read(&self, notice: &Notification) -> Result<(), RequestError> {
        let Some(cursor) = notice.system_cursor else {
            return Ok(());
        };
        if notice.owner != self.owner() {
            return Err(unavailable("这条通知属于其他账号。"));
        }
        let csrf = self.csrf()?.to_owned();
        self.get_envelope::<serde::de::IgnoredAny>(
            MESSAGES,
            "/x/sys-msg/update_cursor",
            [("cursor", cursor.to_string()), ("csrf", csrf)],
            false,
        )?
        .checked()
        .map(drop)
    }

    pub fn delete_notification(&self, notice: &Notification) -> Result<(), RequestError> {
        let id = self.notice_id(notice)?;
        let kind = match notice.kind {
            NoticeKind::Like => "0",
            NoticeKind::Reply => "1",
            NoticeKind::Mention => "2",
            NoticeKind::System => {
                let csrf = self.csrf()?.to_owned();
                return self.post_json(MESSAGES, "/x/sys-msg/del_notify_list",
                    [("mobi_app", "android".into()), ("csrf", csrf.clone())],
                    json!({"csrf": csrf, "ids": [id], "station_ids": [], "type": 4, "mobi_app": "android"}));
            }
        };
        self.post(
            API,
            "/x/msgfeed/del",
            web_fields().chain([("tp", kind.into()), ("id", id.to_string())]),
            false,
        )
    }

    pub fn set_like_muted(&self, notice: &Notification, muted: bool) -> Result<(), RequestError> {
        let id = self.like_notice_id(notice)?;
        self.post(
            API,
            "/x/msgfeed/notice",
            feed_fields().chain([
                ("tp", "0".into()),
                ("id", id.to_string()),
                ("notice_state", u8::from(muted).to_string()),
            ]),
            false,
        )
    }

    pub fn like_details(
        &self,
        notice: &Notification,
        cursor: Option<&LikeCursor>,
    ) -> Result<LikePage, RequestError> {
        #[derive(Deserialize)]
        struct WirePage {
            page: Option<Cursor>,
            items: Option<Vec<WireLike>>,
        }
        #[derive(Deserialize)]
        struct WireLike {
            user: Option<WireUser>,
            like_time: Option<u64>,
        }

        let card = self.like_notice_id(notice)?;
        if cursor.is_some_and(|cursor| cursor.card != card || cursor.owner != self.owner()) {
            return Err(unavailable("这条分页记录属于其他点赞详情。"));
        }
        let page = cursor.map_or(1, |cursor| cursor.page);
        let result: WirePage = self.get(
            API,
            "/x/msgfeed/like_detail",
            feed_fields().chain([
                ("card_id", card.to_string()),
                ("pn", page.to_string()),
                ("last_mid", cursor.map_or(0, |cursor| cursor.last_mid.get()).to_string()),
            ]),
            false,
        )?;
        let items: Vec<_> = result
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| {
                let user = item.user?;
                Some(LikeActor {
                    uid: user.mid.and_then(NonZeroU64::new),
                    name: user.nickname.unwrap_or_default(),
                    avatar: user.avatar.as_deref().and_then(image_url).map(Into::into),
                    timestamp: item.like_time.unwrap_or_default(),
                })
            })
            .collect();
        let next = result.page.filter(|page| !page.is_end).and_then(|_| {
            let last_mid = items.last()?.uid?;
            cursor
                .is_none_or(|cursor| cursor.last_mid != last_mid)
                .then(|| LikeCursor {
                    owner: self.owner(),
                    card,
                    page: page.saturating_add(1),
                    last_mid,
                })
        });
        Ok(LikePage { items, next })
    }

    fn like_notice_id(&self, notice: &Notification) -> Result<u64, RequestError> {
        if notice.kind != NoticeKind::Like {
            return Err(unavailable("这条通知没有点赞详情。"));
        }
        self.notice_id(notice)
    }

    fn notice_id(&self, notice: &Notification) -> Result<u64, RequestError> {
        if notice.owner != self.owner() {
            return Err(unavailable("这条通知属于其他账号。"));
        }
        notice.id.ok_or_else(|| unavailable("这条通知没有可用的编号。"))
    }
}

fn feed_fields() -> impl Iterator<Item = (&'static str, String)> {
    web_fields().chain([("platform", "web".into()), ("web_location", "333.40164".into())])
}

#[derive(Default, Deserialize)]
struct WireFeed {
    items: Option<Vec<WireNotice>>,
    cursor: Option<Cursor>,
}

#[derive(Deserialize)]
struct Cursor {
    #[serde(default, deserialize_with = "wire_number")]
    id: Option<u64>,
    #[serde(default, deserialize_with = "wire_number")]
    time: Option<u64>,
    #[serde(default)]
    is_end: bool,
}

#[derive(Deserialize)]
struct WireNotice {
    #[serde(default, deserialize_with = "wire_number")]
    id: Option<u64>,
    user: Option<WireUser>,
    users: Option<Vec<WireUser>>,
    item: Option<WireNoticeContent>,
    counts: Option<u64>,
    reply_time: Option<u64>,
    at_time: Option<u64>,
    like_time: Option<u64>,
    #[serde(default)]
    notice_state: Flag,
}

#[derive(Deserialize)]
struct WireUser {
    #[serde(default, deserialize_with = "wire_number")]
    mid: Option<u64>,
    nickname: Option<String>,
    avatar: Option<String>,
}

#[derive(Default, Deserialize)]
struct WireNoticeContent {
    title: Option<String>,
    business: Option<String>,
    uri: Option<String>,
    native_uri: Option<String>,
    source_content: Option<String>,
    target_reply_content: Option<String>,
    root_reply_content: Option<String>,
    cover: Option<String>,
    image: Option<String>,
    #[serde(rename = "type")]
    kind: Option<Value>,
}

impl WireNoticeContent {
    fn subject(&self, target: Option<&MessageTarget>) -> NoticeSubject {
        let business = self.business.as_deref().unwrap_or_default();
        let kind = self.kind.as_ref().and_then(Value::as_str).unwrap_or_default();
        if business.contains("评论") || matches!(kind, "reply" | "comment") {
            return NoticeSubject::Comment;
        }
        match target {
            Some(MessageTarget::Content(LinkTarget::VideoComment(_, _))) => NoticeSubject::Comment,
            Some(MessageTarget::Content(LinkTarget::Page(url))) if url.path().starts_with("/opus/") => {
                NoticeSubject::Dynamic
            }
            _ if business.contains("动态") || matches!(kind, "dynamic" | "opus") => {
                NoticeSubject::Dynamic
            }
            Some(MessageTarget::Content(LinkTarget::Video(_))) => NoticeSubject::Video,
            _ if business.contains("视频") || matches!(kind, "video" | "archive") => {
                NoticeSubject::Video
            }
            _ => NoticeSubject::Unknown,
        }
    }
}

impl WireNotice {
    fn into_notice(self, kind: NoticeKind, owner: NonZeroU64) -> Notification {
        let notice = self.item.unwrap_or_default();
        let actors = self
            .user
            .into_iter()
            .chain(self.users.into_iter().flatten())
            .map(|actor| NoticeActor {
                name: actor.nickname.unwrap_or_default(),
                avatar: actor.avatar.as_deref().and_then(image_url).map(Into::into),
            })
            .collect();
        let target = notice
            .native_uri
            .as_deref()
            .and_then(MessageTarget::parse)
            .or_else(|| notice.uri.as_deref().and_then(MessageTarget::parse));
        let subject = notice.subject(target.as_ref());
        let (content, quoted_reply) = if matches!(kind, NoticeKind::Reply | NoticeKind::Mention) {
            let content = notice.source_content.unwrap_or_default();
            let title = notice
                .title
                .clone()
                .filter(|title| title != notice.business.as_deref().unwrap_or_default());
            let quote = [title, notice.target_reply_content, notice.root_reply_content]
                .into_iter()
                .flatten()
                .find(|quote| !quote.trim().is_empty() && quote.trim() != content.trim());
            (content, quote)
        } else {
            (
                notice
                    .source_content
                    .or(notice.target_reply_content)
                    .or(notice.root_reply_content)
                    .unwrap_or_default(),
                None,
            )
        };
        Notification {
            kind,
            actors,
            title: notice.title.or(notice.business).unwrap_or_default(),
            content,
            subject,
            quoted_reply,
            cover: notice
                .cover
                .or(notice.image)
                .as_deref()
                .and_then(image_url)
                .map(Into::into),
            system_segments: Vec::new(),
            target,
            timestamp: self
                .reply_time
                .or(self.at_time)
                .or(self.like_time)
                .and_then(|time| DateTime::from_timestamp(time.try_into().ok()?, 0))
                .map(|time| time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default(),
            likes: self.counts.unwrap_or_default(),
            muted: kind == NoticeKind::Like && self.notice_state.enabled(),
            owner,
            id: self.id,
            system_cursor: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_prefers_the_recipient_comment_over_thread_context() {
        let wire: WireNotice = serde_json::from_value(json!({
            "item": {
                "title": "我的原评",
                "source_content": "对方的新回复",
                "target_reply_content": "另一条线程评论",
                "root_reply_content": "根评论"
            }
        }))
        .unwrap();
        let notice = wire.into_notice(NoticeKind::Reply, NonZeroU64::MIN);
        assert_eq!(notice.content, "对方的新回复");
        assert_eq!(notice.quoted_reply.as_deref(), Some("我的原评"));
    }
}

#[derive(Deserialize)]
struct SystemNotice {
    #[serde(default, deserialize_with = "wire_number")]
    id: Option<u64>,
    #[serde(default, deserialize_with = "wire_number")]
    cursor: Option<u64>,
    title: Option<String>,
    content: Option<String>,
    time_at: Option<String>,
}

impl SystemNotice {
    fn into_notice(self, owner: NonZeroU64) -> Notification {
        let mut content = self.content.unwrap_or_default();
        if let Ok(value) = serde_json::from_str::<Value>(&content)
            && let Some(web) = value["web"].as_str()
        {
            content = web.to_owned();
        }
        let system_segments = system::segments(&content);
        let target = (!system_segments
            .iter()
            .any(|segment| matches!(segment, SystemNoticeSegment::Link { .. })))
        .then(|| system_link(&content))
        .flatten();
        let content = system_segments
            .iter()
            .map(SystemNoticeSegment::text)
            .collect::<String>();
        Notification {
            kind: NoticeKind::System,
            actors: Vec::new(),
            title: self.title.unwrap_or_default(),
            content,
            subject: NoticeSubject::Unknown,
            quoted_reply: None,
            cover: None,
            system_segments,
            target,
            timestamp: self.time_at.unwrap_or_default(),
            likes: 0,
            muted: false,
            owner,
            id: self.id,
            system_cursor: self.cursor,
        }
    }
}

fn system_link(content: &str) -> Option<MessageTarget> {
    #[expect(
        clippy::expect_used,
        reason = "the system notice link regex is a fixed valid pattern"
    )]
    static LINKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)((?:https?://|bilibili://|www\.)[^\s<>"'{}【】（）]+)|【([^】]+)】|（([0-9]+)）"#,
        )
        .expect("system notice links")
    });
    LINKS.captures_iter(content).find_map(|parts| {
        if let Some(link) = parts.get(1) {
            let link = link
                .as_str()
                .trim_end_matches(['。', '，', '、', '！', '；', ')', ']'])
                .replace("&amp;", "&");
            if link.starts_with("www.") {
                return MessageTarget::parse(&format!("https://{link}"));
            }
            return MessageTarget::parse(&link);
        }
        if let Some(video) = parts.get(2) {
            return video
                .as_str()
                .split_whitespace()
                .find_map(|word| match LinkTarget::parse(word) {
                    Some(LinkTarget::Video(link)) => {
                        Some(MessageTarget::Content(LinkTarget::Video(link)))
                    }
                    _ => None,
                });
        }
        let id: NonZeroU64 = parts.get(3)?.as_str().parse().ok()?;
        MessageTarget::parse(&format!("https://www.bilibili.com/opus/{id}"))
    })
}
