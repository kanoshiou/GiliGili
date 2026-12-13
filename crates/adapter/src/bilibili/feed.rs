mod actions;
mod response;

use std::collections::HashSet;

use app_core::feed::*;
use reqwest::{
    blocking::Response,
    header::{self, HeaderValue},
};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::{
    Api, Envelope, Origin, RequestError, SITE,
    accounts::Buvid,
    api_error, http_error,
    links::{Bvid, VideoId},
    signing::sign_app_query,
};
use crate::bilibili::network::{HttpError, ResponseRead};
use response::{app_card, app_cursor, array, season_card, video_card, weekly_issue};

const APP: &str = "https://app.bilibili.com";
const APP_AGENT: &str = "Mozilla/5.0 BiliDroid/2.0.1 (bbcallen@gmail.com) os/android model/android_hd mobi_app/android_hd build/2001100 channel/master innerVer/2001100 osVer/15 network/2";
const POPULAR_SIZE: usize = 20;
const HISTORY_SIZE: usize = 100;

#[derive(Clone, Copy)]
enum RankId {
    Region(u16),
    Season(u8),
}

fn rank_id(category: RankCategory) -> RankId {
    use RankId::{Region, Season};
    match category {
        RankCategory::All => Region(0),
        RankCategory::Anime => Season(1),
        RankCategory::Guochuang => Season(4),
        RankCategory::Douga => Region(1005),
        RankCategory::Music => Region(1003),
        RankCategory::Dance => Region(1004),
        RankCategory::Game => Region(1008),
        RankCategory::Knowledge => Region(1010),
        RankCategory::Tech => Region(1012),
        RankCategory::Sports => Region(1018),
        RankCategory::Car => Region(1013),
        RankCategory::Food => Region(1020),
        RankCategory::Animal => Region(1024),
        RankCategory::Kichiku => Region(1007),
        RankCategory::Fashion => Region(1014),
        RankCategory::Ent => Region(1002),
        RankCategory::Cinephile => Region(1001),
        RankCategory::Documentary => Season(3),
        RankCategory::Movie => Season(2),
        RankCategory::Tv => Season(5),
        RankCategory::Variety => Season(7),
    }
}

impl Api {
    fn app_recommendations(
        &self,
        request: PageRequest,
        access_key: Option<&str>,
        buvid: Option<&Buvid>,
    ) -> Result<Page, RequestError> {
        let (index, pull) = match request {
            PageRequest::Initial | PageRequest::Refresh(_) => (0, "true"),
            PageRequest::More(index) => (index, "false"),
        };
        let mut params = [
            ("build", "8430300"),
            ("c_locale", "zh_CN"),
            ("channel", "master"),
            ("column", "2"),
            ("device", "phone"),
            ("device_name", "android"),
            ("device_type", "0"),
            ("disable_rcmd", "0"),
            ("flush", "8"),
            ("fnval", "976"),
            ("fnver", "0"),
            ("force_host", "2"),
            ("fourk", "1"),
            ("guidance", "1"),
            ("https_url_req", "1"),
            ("idx", &index.to_string()),
            ("mobi_app", "android_i"),
            ("network", "wifi"),
            ("platform", "android"),
            ("player_net", "1"),
            ("pull", pull),
            ("qn", "32"),
            ("recsys_mode", "0"),
            ("s_locale", "zh_CN"),
            ("splash_id", ""),
            ("statistics", r#"{"appId":1,"platform":3,"version":"8.43.0","abtest":""}"#),
            ("voice_balance", "0"),
        ]
        .map(|(key, value)| (key, value.to_owned()))
        .to_vec();
        if let Some(access_key) = access_key {
            params.push(("access_key", access_key.into()));
        }
        let mut request = self
            .transport
            .get(format!("{APP}/x/v2/feed/index"))
            .no_redirect()
            .header(header::ACCEPT, "application/json")
            .header(header::USER_AGENT, APP_AGENT)
            .header("app-key", "android_hd")
            .header("env", "prod")
            .query_pairs(sign_app_query(params)?);
        if let Some(buvid) = buvid {
            request = request.header("buvid", buvid.as_str());
        }
        let data = feed_data(self.read_feed_response(request.call())?)?;
        let rows = array(&data["items"])?;
        Ok(Page {
            cards: rows.iter().filter_map(app_card).collect(),
            next: app_cursor(rows).filter(|cursor| *cursor != index),
        })
    }

    fn wbi_feed(
        &self,
        endpoint: &str,
        params: impl IntoIterator<Item = (&'static str, String)>,
        referer: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Value, RequestError> {
        let url = Origin::Api.with_path(endpoint);
        self.transport.check_cooldown(&url).map_err(http_error)?;
        let params = self.sign_wbi_query(params, cookie)?;
        feed_data(self.request_feed(url, params, referer, cookie)?)
    }

    fn feed_get(
        &self,
        endpoint: &str,
        params: impl IntoIterator<Item = (&'static str, String)>,
        referer: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Value, RequestError> {
        self.request_feed(Origin::Api.with_path(endpoint), params, referer, cookie)
    }

    fn request_feed(
        &self,
        url: Url,
        params: impl IntoIterator<Item = (&'static str, String)>,
        referer: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Value, RequestError> {
        let mut request = self
            .transport
            .get(url)
            .no_redirect()
            .header(header::REFERER, referer)
            .header(header::ORIGIN, super::WEB_ORIGIN)
            .header(header::ACCEPT, "application/json")
            .query_pairs(params);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        self.read_feed_response(request.call())
    }

    fn read_feed_response(&self, response: Result<Response, HttpError>) -> Result<Value, RequestError> {
        let mut response = response.map_err(http_error)?;
        let data: Value = response.read_json().map_err(http_error)?;
        if let Some(code) = data["code"].as_i64().and_then(|code| i32::try_from(code).ok()) {
            self.transport.observe_api_code(response.url(), code);
        }
        Ok(data)
    }
}

fn checked(response: &Value) -> Result<(), RequestError> {
    let status = Envelope::<serde::de::IgnoredAny>::deserialize(response).map_err(|_| missing_data())?;
    if status.code == 0 {
        Ok(())
    } else {
        Err(api_error(status.code, status.message))
    }
}

fn feed_data(mut response: Value) -> Result<Value, RequestError> {
    checked(&response)?;
    for key in ["data", "result"] {
        if let Some(value) = response.get_mut(key).filter(|value| !value.is_null()) {
            return Ok(value.take());
        }
    }
    Err(missing_data())
}

fn missing_data() -> RequestError {
    RequestError::InvalidResponse("哔哩哔哩未返回所需的列表数据。".into())
}

impl Feeds for Api {
    fn recommendations(
        &self,
        source: Source,
        request: PageRequest,
        cookie: Option<&HeaderValue>,
        access_key: Option<&str>,
        buvid: Option<&Buvid>,
    ) -> Result<Page, RequestError> {
        if source == Source::App {
            return self.app_recommendations(request, access_key, buvid);
        }
        let (index, operation) = match request {
            PageRequest::Initial => (0, "0"),
            PageRequest::Refresh(index) => (index, "3"),
            PageRequest::More(index) => (index, "4"),
        };
        let index_param = index.to_string();
        let mut params = vec![("fresh_idx", index_param.clone()), ("fresh_type", operation.into())];
        params.extend(match source {
            Source::App => unreachable!(),
            Source::Web => [
                ("version", "1".into()),
                ("feed_version", "V8".into()),
                ("homepage_ver", "1".into()),
                ("ps", "20".into()),
                ("brush", index_param),
            ]
            .to_vec(),
            Source::Desktop => [
                ("plat", "1".into()),
                ("feed_version", "V1".into()),
                ("ps", "30".into()),
                ("x_num", "3".into()),
                ("y_num", "4".into()),
                ("pc_wx_install", "0".into()),
                ("pc_wx_gm_install", "0".into()),
            ]
            .to_vec(),
        });
        let data = self.wbi_feed("/x/web-interface/wbi/index/top/feed/rcmd", params, SITE, cookie)?;
        let rows = array(&data["item"])?;
        Ok(Page {
            cards: rows.iter().filter_map(video_card).collect(),
            next: if rows.is_empty() {
                None
            } else {
                index.checked_add(1)
            },
        })
    }

    fn popular_page(&self, page: u32, cookie: Option<&HeaderValue>) -> Result<Page, RequestError> {
        let page = page.max(1);
        let query = [("pn", page.to_string()), ("ps", POPULAR_SIZE.to_string())];
        let data: Value = if let Some(cookie) = cookie {
            feed_data(self.feed_get(
                super::PublicEndpoint::Popular.path(),
                query,
                SITE,
                Some(cookie),
            )?)?
        } else {
            self.public_envelope(super::PublicEndpoint::Popular, query)?
                .into_data()?
        };
        let rows = array(&data["list"])?;
        let has_more = !rows.is_empty()
            && data["no_more"]
                .as_bool()
                .map_or(rows.len() >= POPULAR_SIZE, |value| !value);
        Ok(Page {
            cards: rows.iter().filter_map(video_card).collect(),
            next: if has_more { page.checked_add(1) } else { None },
        })
    }

    fn classics(&self, page: u32, cookie: Option<&HeaderValue>) -> Result<Page, RequestError> {
        let page = page.max(1);
        let data = self.wbi_feed(
            "/x/web-interface/popular/precious",
            [
                ("page", page.to_string()),
                ("page_size", HISTORY_SIZE.to_string()),
                ("web_location", "333.934".into()),
            ],
            "https://www.bilibili.com/v/popular/history",
            cookie,
        )?;
        let rows = array(&data["list"])?;
        Ok(Page {
            cards: rows.iter().filter_map(video_card).collect(),
            next: None,
        })
    }

    fn ranking_cards(
        &self,
        category: RankCategory,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Card>, RequestError> {
        match rank_id(category) {
            RankId::Region(id) => {
                let data = self.wbi_feed(
                    "/x/web-interface/ranking/v2",
                    [("rid", id.to_string()), ("type", "all".into())],
                    SITE,
                    cookie,
                )?;
                Ok(array(&data["list"])?.iter().filter_map(video_card).collect())
            }
            RankId::Season(kind) => {
                let endpoint = if kind == 1 {
                    "/pgc/web/rank/list"
                } else {
                    "/pgc/season/rank/web/list"
                };
                let data = self.wbi_feed(
                    endpoint,
                    [("season_type", kind.to_string()), ("day", "3".into())],
                    SITE,
                    cookie,
                )?;
                Ok(array(&data["list"])?.iter().filter_map(season_card).collect())
            }
        }
    }

    fn weekly_issues(&self, cookie: Option<&HeaderValue>) -> Result<Vec<WeeklyIssue>, RequestError> {
        let data = self.wbi_feed(
            "/x/web-interface/popular/series/list",
            [("web_location", "333.934".into())],
            "https://www.bilibili.com/v/popular/weekly",
            cookie,
        )?;
        Ok(array(&data["list"])?.iter().filter_map(weekly_issue).collect())
    }

    fn weekly(&self, number: u32, cookie: Option<&HeaderValue>) -> Result<Vec<Card>, RequestError> {
        let data = self.wbi_feed(
            "/x/web-interface/popular/series/one",
            [("number", number.to_string()), ("web_location", "333.934".into())],
            &format!("https://www.bilibili.com/v/popular/weekly?num={number}"),
            cookie,
        )?;
        Ok(array(&data["list"])?.iter().filter_map(video_card).collect())
    }

    fn related_cards(
        &self,
        bvid: &Bvid,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Card>, RequestError> {
        let data = feed_data(self.feed_get(
            "/x/web-interface/archive/related",
            [("bvid", bvid.to_string())],
            &format!("{SITE}video/{bvid}/"),
            cookie,
        )?)?;
        let mut seen = HashSet::new();
        Ok(array(&data)?
            .iter()
            .filter_map(video_card)
            .filter(|card| card.bvid().as_ref() != Some(bvid) && seen.insert(card.target.clone()))
            .collect())
    }
}
