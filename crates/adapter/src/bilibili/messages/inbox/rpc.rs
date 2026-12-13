use app_core::messages::MessagesSession;
use std::{collections::BTreeMap, num::NonZeroU64};

use prost::Message;

use super::SessionGroup;
use crate::bilibili::{
    RequestError, image_url,
    messages::{
        Conversation, ConversationId, Inbox, InboxCursor, InboxEntry, InboxMenu, MessageTarget,
        NoticeKind, MessagesClient, unavailable,
    },
};
use app_core::messages::{InboxOffset, InboxPosition};

const SESSION_RPC: &str = "bilibili.app.im.v1.im";

impl MessagesClient {
    pub(in crate::bilibili::messages::inbox) fn app_inbox(
        &self,
        group: SessionGroup,
        cursor: Option<&InboxCursor>,
    ) -> Result<Inbox, RequestError> {
        let offsets = match cursor.map(|cursor| &cursor.position) {
            Some(InboxPosition::App(offsets)) => offsets
                .iter()
                .map(|(&group, offset)| (group, Offset { normal: offset.normal, top: offset.top }))
                .collect(),
            None => BTreeMap::new(),
            Some(InboxPosition::Web(_)) => {
                return Err(unavailable("这条分页记录属于其他登录会话。"));
            }
        };
        let request = ListRequest {
            page: Some(Page { offsets, has_more: false }),
            group: if group == SessionGroup::MAIN { 0 } else { group.0 },
        };
        let (sessions, actions, outside, page) = if group == SessionGroup::MAIN {
            let response: Main = self.im_rpc(SESSION_RPC, "SessionMain", request)?;
            (response.sessions, response.actions, response.outside, response.page)
        } else {
            let response: Secondary = self.im_rpc(SESSION_RPC, "SessionSecondary", request)?;
            (response.sessions, response.actions, response.outside, response.page)
        };

        let mut menu = InboxMenu::default();
        let mut entries: Vec<_> = sessions.into_iter().filter_map(Session::into_entry).collect();
        for action in actions.into_iter().chain(outside) {
            match action.kind {
                1 => menu.read_all = true,
                2 => menu.settings = true,
                8 => menu.contacts = true,
                9 => menu.clear = true,
                _ if cursor.is_none() && !action.url.is_empty() && !action.title.is_empty() => {
                    let Some(target) = MessageTarget::parse(&action.url) else {
                        continue;
                    };
                    entries.push(InboxEntry::Link {
                        title: action.title,
                        preview: String::new(),
                        avatar: image_url(&action.icon).map(Into::into),
                        unread: 0,
                        target,
                    });
                }
                _ => {}
            }
        }
        let next = page
            .filter(|page| page.has_more && !page.offsets.is_empty())
            .map(|page| {
                page.offsets
                    .into_iter()
                    .map(|(group, offset)| {
                        (group, InboxOffset { normal: offset.normal, top: offset.top })
                    })
                    .collect()
            })
            .filter(|offsets| {
                cursor.is_none_or(|cursor| match &cursor.position {
                    InboxPosition::App(previous) => previous != offsets,
                    InboxPosition::Web(_) => false,
                })
            })
            .map(|offsets| InboxCursor {
                group,
                owner: self.owner(),
                position: InboxPosition::App(offsets),
            });
        Ok(Inbox { entries, next, menu })
    }

    pub(in crate::bilibili::messages::inbox) fn app_group_action(
        &self,
        action: &str,
        group: SessionGroup,
    ) -> Result<(), RequestError> {
        self.im_rpc(SESSION_RPC, action, GroupRequest { group: group.0 })
    }
}

#[derive(Message)]
struct ListRequest {
    #[prost(message, optional, tag = "2")]
    page: Option<Page>,
    #[prost(int32, tag = "3")]
    group: i32,
}

#[derive(Message)]
struct GroupRequest {
    #[prost(int32, tag = "1")]
    group: i32,
}

#[derive(Message)]
struct Main {
    #[prost(message, optional, tag = "1")]
    page: Option<Page>,
    #[prost(message, repeated, tag = "5")]
    sessions: Vec<Session>,
    #[prost(message, repeated, tag = "6")]
    actions: Vec<Action>,
    #[prost(message, repeated, tag = "7")]
    outside: Vec<Action>,
}

#[derive(Message)]
struct Secondary {
    #[prost(message, optional, tag = "1")]
    page: Option<Page>,
    #[prost(message, repeated, tag = "3")]
    sessions: Vec<Session>,
    #[prost(message, repeated, tag = "4")]
    actions: Vec<Action>,
    #[prost(message, repeated, tag = "5")]
    outside: Vec<Action>,
}

#[derive(Clone, Message, PartialEq, Eq)]
pub(in crate::bilibili::messages) struct Page {
    #[prost(btree_map = "int32, message", tag = "1")]
    offsets: BTreeMap<i32, Offset>,
    #[prost(bool, tag = "2")]
    has_more: bool,
}

#[derive(Clone, Message, PartialEq, Eq)]
struct Offset {
    #[prost(int64, tag = "1")]
    normal: i64,
    #[prost(int64, tag = "2")]
    top: i64,
}

#[derive(Message)]
struct Action {
    #[prost(string, tag = "1")]
    title: String,
    #[prost(string, tag = "2")]
    icon: String,
    #[prost(string, tag = "3")]
    url: String,
    #[prost(int32, tag = "4")]
    kind: i32,
}

#[derive(Message)]
struct Session {
    #[prost(message, optional, tag = "1")]
    id: Option<SessionId>,
    #[prost(message, optional, tag = "2")]
    info: Option<Info>,
    #[prost(message, optional, tag = "3")]
    unread: Option<Unread>,
    #[prost(message, optional, tag = "4")]
    summary: Option<Summary>,
    #[prost(uint64, tag = "5")]
    timestamp: u64,
    #[prost(bool, tag = "6")]
    pinned: bool,
    #[prost(bool, tag = "8")]
    muted: bool,
    #[prost(string, tag = "9")]
    url: String,
}

impl Session {
    fn into_entry(self) -> Option<InboxEntry> {
        let id = self.id?.kind?;
        let info = self.info.unwrap_or_default();
        let avatar = info.avatar.and_then(Avatar::url);
        let unread = self.unread.map_or(0, |unread| match unread.style {
            1 => 1,
            2 => unread.number,
            _ => 0,
        });
        let preview = self.summary.map_or_else(String::new, |summary| summary.raw);
        let id = match id {
            session_id::Kind::Direct(peer) => ConversationId::direct(NonZeroU64::new(peer.id)?),
            session_id::Kind::Group(group) => ConversationId::Group(NonZeroU64::new(group.id)?),
            session_id::Kind::Fold(fold) => {
                let group = match fold.kind {
                    2 | 3 => SessionGroup::GROUP,
                    4 => SessionGroup::UNFOLLOWED,
                    5 => SessionGroup::STRANGER,
                    6 => SessionGroup::DUSTBIN,
                    7 | 10 => SessionGroup::CUSTOMER,
                    9 => SessionGroup::AI,
                    _ => return None,
                };
                return Some(InboxEntry::Group {
                    group,
                    title: if info.name.is_empty() {
                        group.title().into()
                    } else {
                        info.name
                    },
                    preview,
                    avatar,
                    unread,
                });
            }
            session_id::Kind::System(_) | session_id::Kind::Customer(_) => {
                let target = match id {
                    session_id::Kind::System(Fold { kind: 8 }) => {
                        MessageTarget::Notices(NoticeKind::System)
                    }
                    _ => MessageTarget::parse(&self.url)?,
                };
                return Some(InboxEntry::Link { title: info.name, preview, avatar, unread, target });
            }
        };
        Some(InboxEntry::Conversation(Conversation {
            id,
            name: if info.name.is_empty() {
                id.uid().to_string()
            } else {
                info.name
            },
            avatar,
            preview,
            unread,
            pinned: self.pinned,
            muted: self.muted,
            timestamp: self.timestamp / 1_000_000,
        }))
    }
}

#[derive(Message)]
struct SessionId {
    #[prost(oneof = "session_id::Kind", tags = "1, 2, 3, 4, 5")]
    kind: Option<session_id::Kind>,
}

mod session_id {
    #[derive(prost::Oneof)]
    pub(super) enum Kind {
        #[prost(message, tag = "1")]
        Direct(super::Peer),
        #[prost(message, tag = "2")]
        Group(super::Peer),
        #[prost(message, tag = "3")]
        Fold(super::Fold),
        #[prost(message, tag = "4")]
        System(super::Fold),
        #[prost(message, tag = "5")]
        Customer(super::Peer),
    }
}

#[derive(Message)]
struct Peer {
    #[prost(uint64, tag = "1")]
    id: u64,
}

#[derive(Message)]
struct Fold {
    #[prost(int32, tag = "1")]
    kind: i32,
}

#[derive(Message)]
struct Info {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, optional, tag = "3")]
    avatar: Option<Avatar>,
}

#[derive(Message)]
struct Summary {
    #[prost(string, tag = "1")]
    raw: String,
}

#[derive(Message)]
struct Unread {
    #[prost(int32, tag = "1")]
    style: i32,
    #[prost(uint64, tag = "2")]
    number: u64,
}

#[derive(Message)]
struct Avatar {
    #[prost(message, repeated, tag = "2")]
    layers: Vec<Layers>,
    #[prost(message, optional, tag = "3")]
    fallback: Option<Layers>,
}

impl Avatar {
    fn url(self) -> Option<String> {
        self.fallback
            .into_iter()
            .chain(self.layers)
            .flat_map(|group| group.layers)
            .find_map(|layer| {
                let resource = layer.resource?;
                let url = resource
                    .image
                    .or(resource.animation)
                    .or(resource.native)?
                    .source?
                    .remote?
                    .url;
                image_url(&url).map(Into::into)
            })
    }
}

#[derive(Message)]
struct Layers {
    #[prost(message, repeated, tag = "2")]
    layers: Vec<Layer>,
}

#[derive(Message)]
struct Layer {
    #[prost(message, optional, tag = "5")]
    resource: Option<Resource>,
}

#[derive(Message)]
struct Resource {
    #[prost(message, optional, tag = "2")]
    image: Option<ResourceKind>,
    #[prost(message, optional, tag = "3")]
    animation: Option<ResourceKind>,
    #[prost(message, optional, tag = "4")]
    native: Option<ResourceKind>,
}

#[derive(Message)]
struct ResourceKind {
    #[prost(message, optional, tag = "1")]
    source: Option<Source>,
}

#[derive(Message)]
struct Source {
    #[prost(message, optional, tag = "3")]
    remote: Option<Remote>,
}

#[derive(Message)]
struct Remote {
    #[prost(string, tag = "1")]
    url: String,
}
