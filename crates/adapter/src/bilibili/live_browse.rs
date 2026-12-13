use app_core::accounts::{Session, Buvid};
use std::{
    num::{NonZeroU32, NonZeroU64},
    str::FromStr,
};

use app_core::live_browse::{LiveArea, LiveDirectory, LiveRoomCard, LiveRoomPage, LiveSubarea};
use http::{HeaderValue, header};
use serde::{Deserialize, Deserializer, de};

use super::{
    Api, Envelope, LIVE_API, LIVE_SITE, RequestError, cover_url, http_error, image_url,
    signing::sign_app_query,
};

#[derive(Deserialize)]
struct WireLiveArea {
    id: NonZeroU32,
    name: String,
    #[serde(default, rename = "list")]
    children: Vec<WireLiveSubarea>,
}

#[derive(Deserialize)]
struct WireLiveSubarea {
    #[serde(deserialize_with = "subarea_id")]
    id: NonZeroU32,
    name: String,
}

impl From<WireLiveArea> for LiveArea {
    fn from(area: WireLiveArea) -> Self {
        Self {
            id: area.id,
            name: area.name,
            children: area.children.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<WireLiveSubarea> for LiveSubarea {
    fn from(area: WireLiveSubarea) -> Self {
        Self { id: area.id, name: area.name }
    }
}

fn hot_request<'a>(
    transport: &'a super::network::Transport,
    page: NonZeroU32,
    session: Option<&Session>,
    buvid: Option<&Buvid>,
) -> Result<super::network::Request<'a>, RequestError> {
    let access_key = session.and_then(Session::access_key);
    let query = sign_app_query(
        [
            ("actionKey", "appkey"),
            ("build", "8430300"),
            ("c_locale", "zh_CN"),
            ("channel", "master"),
            ("device", "android"),
            ("device_name", "android"),
            ("device_type", "0"),
            ("disable_rcmd", "0"),
            ("fnval", "912"),
            ("https_url_req", "1"),
            ("mobi_app", "android"),
            ("network", "wifi"),
            ("page", &page.to_string()),
            ("platform", "android"),
            ("s_locale", "zh_CN"),
            ("scale", "2"),
            ("statistics", r#"{"appId":1,"platform":3,"version":"8.43.0","abtest":""}"#),
            ("version", "8.43.0"),
        ]
        .into_iter()
        .chain(access_key.map(|key| ("access_key", key))),
    )?;
    let mut request = transport
            .get(format!("{LIVE_API}/xlive/app-interface/v2/index/feed"))
            .no_redirect()
            .header(header::ACCEPT, "application/json")
            .header(header::REFERER, LIVE_SITE)
            .header(header::USER_AGENT, "Mozilla/5.0 BiliDroid/8.43.0 (bbcallen@gmail.com) os/android model/android mobi_app/android build/8430300 channel/master innerVer/8430300 osVer/15 network/2")
            .header("app-key", "android")
            .header("env", "prod")
            .query_pairs(query);
    if let Some(buvid) = buvid {
        request = request.header("buvid", buvid.as_str());
    }
    if access_key.is_none()
        && let Some(session) = session
    {
        request = request.header(header::COOKIE, session.cookie_header(buvid));
    }
    Ok(request)
}

impl LiveDirectory for Api {
    fn live_hot(
        &self,
        page: NonZeroU32,
        session: Option<&Session>,
        buvid: Option<&Buvid>,
    ) -> Result<LiveRoomPage, RequestError> {
        let request = hot_request(&self.transport, page, session, buvid)?;
        let response = request.call().map_err(http_error)?;
        let data: HotRoomList = Envelope::read(response)?.into_data()?;
        let rooms = data
            .card_list
            .into_iter()
            .flatten()
            .filter_map(|item| match item {
                HotItem::Room { card_data } => card_data.small_card_v1.into_card(),
                HotItem::Other => None,
            })
            .collect::<Vec<_>>();
        Ok(LiveRoomPage {
            has_next: data.has_more == 1 && !rooms.is_empty(),
            rooms,
        })
    }

    fn live_following(
        &self,
        page: NonZeroU32,
        cookie: &HeaderValue,
    ) -> Result<LiveRoomPage, RequestError> {
        const PAGE_SIZE: u32 = 9;
        let data: FollowingRoomList = self.authenticated_get(
            LIVE_API,
            "/xlive/web-ucenter/user/following",
            LIVE_SITE,
            &[
                ("page", &page.to_string()),
                ("page_size", &PAGE_SIZE.to_string()),
                ("ignoreRecord", "1"),
                ("hit_ab", "true"),
            ],
            Some(cookie),
        )?;
        Ok(LiveRoomPage {
            has_next: data.total_page.is_some_and(|total| page.get() < total),
            rooms: data
                .list
                .into_iter()
                .flatten()
                .filter(|room| room.live_status == Some(1))
                .filter_map(Room::into_card)
                .collect(),
        })
    }

    fn live_areas(&self, cookie: Option<&HeaderValue>) -> Result<Vec<LiveArea>, RequestError> {
        let areas: Vec<WireLiveArea> =
            self.authenticated_get(LIVE_API, "/room/v1/Area/getList", LIVE_SITE, &[], cookie)?;
        Ok(areas.into_iter().map(Into::into).collect())
    }

    fn live_area_rooms(
        &self,
        parent: NonZeroU32,
        child: Option<NonZeroU32>,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<LiveRoomPage, RequestError> {
        const PAGE_SIZE: u32 = 30;
        let data: AreaRoomList = self.authenticated_get(
            LIVE_API,
            "/room/v3/area/getRoomList",
            LIVE_SITE,
            &[
                ("platform", "web"),
                ("parent_area_id", &parent.to_string()),
                ("cate_id", "0"),
                ("area_id", &child.map_or(0, NonZeroU32::get).to_string()),
                ("sort_type", "online"),
                ("page", &page.to_string()),
                ("page_size", &PAGE_SIZE.to_string()),
                ("tag_version", "1"),
            ],
            cookie,
        )?;
        let rooms = data.list.unwrap_or_default();
        Ok(LiveRoomPage {
            has_next: !rooms.is_empty() && page.get().saturating_mul(PAGE_SIZE) < data.count,
            rooms: rooms.into_iter().filter_map(Room::into_card).collect(),
        })
    }
}

#[derive(Deserialize)]
struct HotRoomList {
    card_list: Option<Vec<HotItem>>,
    has_more: u32,
}

#[derive(Deserialize)]
#[serde(tag = "card_type")]
enum HotItem {
    #[serde(rename = "small_card_v1")]
    Room { card_data: HotCard },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct HotCard {
    small_card_v1: Room,
}

#[derive(Deserialize)]
struct FollowingRoomList {
    list: Option<Vec<Room>>,
    #[serde(rename = "totalPage")]
    total_page: Option<u32>,
}

#[derive(Deserialize)]
struct AreaRoomList {
    list: Option<Vec<Room>>,
    count: u32,
}

fn subarea_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<NonZeroU32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(NonZeroU32),
        Text(String),
    }

    match Id::deserialize(deserializer)? {
        Id::Number(id) => Ok(id),
        Id::Text(id) => NonZeroU32::from_str(&id).map_err(de::Error::custom),
    }
}

#[derive(Deserialize)]
struct Room {
    id: Option<u64>,
    roomid: Option<u64>,
    title: Option<String>,
    uname: Option<String>,
    area_name: Option<String>,
    cover: Option<String>,
    system_cover: Option<String>,
    room_cover: Option<String>,
    live_status: Option<u32>,
    online: Option<u64>,
}

impl Room {
    fn into_card(self) -> Option<LiveRoomCard> {
        let room = self.roomid.or(self.id).and_then(NonZeroU64::new)?;
        Some(LiveRoomCard {
            room,
            live: self.live_status.is_none_or(|status| status == 1),
            online: self.online,
            title: self
                .title
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| format!("直播间 {room}")),
            streamer: self.uname.filter(|name| !name.trim().is_empty()),
            area: self.area_name.filter(|area| !area.trim().is_empty()),
            cover: self
                .cover
                .or(self.room_cover)
                .as_deref()
                .and_then(cover_url)
                .map(Into::into),
            first_frame: self.system_cover.as_deref().and_then(image_url).map(Into::into),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::accounts::{Account, Cookies, LoginMethod};

    #[test]
    fn live_hot_selects_app_cookie_or_guest_credentials() {
        let transport = super::super::network::Transport::new(&Default::default()).unwrap();
        let build = |session: Option<&Session>, buvid: Option<&Buvid>| {
            hot_request(&transport, NonZeroU32::MIN, session, buvid)
                .unwrap()
                .build_without_redirects()
        };
        let session = |method, key| {
            Session::new(
                Account { mid: NonZeroU64::MIN, method, name: String::new() },
                Cookies::parse("SESSDATA=fixture").unwrap(),
                key,
            )
        };
        let has_key = |request: &reqwest::blocking::Request| {
            request.url().query_pairs().any(|(key, _)| key == "access_key")
        };
        let guest = build(None, None);
        assert!(!has_key(&guest));
        assert!(!guest.headers().contains_key(header::COOKIE));
        assert!(!guest.headers().contains_key("buvid"));

        let buvid = Buvid::parse("fixture").unwrap();
        let app = build(Some(&session(LoginMethod::App, Some("key".into()))), Some(&buvid));
        assert!(has_key(&app));
        assert!(!app.headers().contains_key(header::COOKIE));
        assert_eq!(app.headers()["buvid"], "fixture");

        let web = build(Some(&session(LoginMethod::Cookie, None)), Some(&buvid));
        assert!(!has_key(&web));
        assert!(web.headers()[header::COOKIE].is_sensitive());
        assert_eq!(web.headers()[header::COOKIE], "SESSDATA=fixture; buvid3=fixture");
    }
}
