use std::{num::NonZeroU64, time::SystemTime};

use async_channel::Receiver;
use http::HeaderValue;
use url::Url;

use crate::{RequestError, danmaku::Part};

pub type Events = Result<LiveEvent, RequestError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveEvent {
    Danmaku(Box<LiveDanmaku>),
    SuperChat(SuperChat),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveDanmaku {
    pub text: String,
    pub sender: Option<DanmakuSender>,
    pub medal: Option<DanmakuMedal>,
    pub image: Option<Url>,
    pub emotes: Vec<(String, Url)>,
    pub id: Option<String>,
    pub reply_to: Option<DanmakuSender>,
    pub report: Option<DanmakuReport>,
}

impl LiveDanmaku {
    pub fn parts(&self) -> impl Iterator<Item = Part> + '_ {
        let mut image = self.image.as_ref();
        let mut remaining = self.text.as_str();
        std::iter::from_fn(move || {
            if let Some(url) = image.take() {
                remaining = "";
                return Some(Part::Emote { label: self.text.clone(), url: url.as_str().into() });
            }
            if remaining.is_empty() {
                return None;
            }
            let next = self
                .emotes
                .iter()
                .filter(|(label, _)| !label.is_empty())
                .filter_map(|(label, url)| Some((remaining.find(label)?, label, url)))
                .min_by_key(|(index, label, _)| (*index, std::cmp::Reverse(label.len())));
            match next {
                Some((0, label, url)) => {
                    remaining = &remaining[label.len()..];
                    Some(Part::Emote { label: label.clone(), url: url.as_str().into() })
                }
                _ => {
                    let end = next.map_or(remaining.len(), |(index, _, _)| index);
                    let (text, tail) = remaining.split_at(end);
                    remaining = tail;
                    Some(Part::Text(text.to_owned()))
                }
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DanmakuSender {
    pub uid: NonZeroU64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DanmakuMedal {
    pub name: String,
    pub level: u64,
    pub lit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DanmakuReport {
    pub id: String,
    pub signature: String,
    pub timestamp: u64,
    pub kind: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuperChat {
    pub id: NonZeroU64,
    pub author: String,
    pub message: String,
    pub price: u32,
    pub expires_at: SystemTime,
}

pub trait LiveEvents {
    fn live_events(
        &self,
        room: NonZeroU64,
        user: Option<NonZeroU64>,
        cookie: Option<HeaderValue>,
    ) -> Receiver<Events>;
}
