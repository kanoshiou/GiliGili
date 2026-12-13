use crate::RequestError;
use http::HeaderValue;
use crate::accounts::{Session, Buvid};
use std::num::{NonZeroU32, NonZeroU64};

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct LiveArea {
    pub id: NonZeroU32,
    pub name: String,
    pub children: Vec<LiveSubarea>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct LiveSubarea {
    pub id: NonZeroU32,
    pub name: String,
}

pub struct LiveRoomPage {
    pub rooms: Vec<LiveRoomCard>,
    pub has_next: bool,
}

pub struct LiveRoomCard {
    pub room: NonZeroU64,
    pub title: String,
    pub streamer: Option<String>,
    pub area: Option<String>,
    pub cover: Option<String>,
    pub first_frame: Option<String>,
    pub live: bool,
    pub online: Option<u64>,
}

pub trait LiveDirectory {
    fn live_hot(
        &self,
        page: NonZeroU32,
        session: Option<&Session>,
        buvid: Option<&Buvid>,
    ) -> Result<LiveRoomPage, RequestError>;

    fn live_following(
        &self,
        page: NonZeroU32,
        cookie: &HeaderValue,
    ) -> Result<LiveRoomPage, RequestError>;

    fn live_areas(&self, cookie: Option<&HeaderValue>) -> Result<Vec<LiveArea>, RequestError>;

    fn live_area_rooms(
        &self,
        parent: NonZeroU32,
        child: Option<NonZeroU32>,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<LiveRoomPage, RequestError>;
}
