pub mod account;
pub mod content;
pub mod relations;

use std::{collections::BTreeSet, num::NonZeroU64};

use app_core::{
    accounts::account_cookie,
    favorites::FavoritePage,
    space::{
        SpaceSession,
        content::{CollectionId, ContentKind, ContentPage, Cursor, Medal, Profile},
        relations::{
            ConnectionEdit, FollowGroup, RelationBatchResult, RelationEdit, RelationList, RelationPage,
            Relationship,
        },
    },
};

use http::{HeaderValue, header};
use serde::de::DeserializeOwned;

use super::{
    API, Api, Envelope, RequestError, SITE,
    accounts::{Buvid, Session},
    api_error, http_error,
    signing::sign_app_query,
};
use crate::bilibili::network::ResponseRead;

const SPACE: &str = "https://space.bilibili.com";
const APP_USER_AGENT: &str = "Mozilla/5.0 BiliDroid/8.43.0 (bbcallen@gmail.com) os/android model/android mobi_app/android build/8430300 channel/master innerVer/8430300 osVer/15 network/2";

#[derive(Clone)]
pub struct SpaceClient {
    api: Api,
    session: Option<Session>,
    cookie: Option<HeaderValue>,
    buvid: Option<Buvid>,
}

impl SpaceClient {
    pub(super) fn new(api: Api, session: Option<Session>, buvid: Option<Buvid>) -> Self {
        let cookie = account_cookie(session.as_ref(), buvid.as_ref());
        Self { api, session, cookie, buvid }
    }

    fn auth(&self) -> Result<&Session, RequestError> {
        self.session
            .as_ref()
            .ok_or_else(|| RequestError::Unavailable("请先登录主账号。".into()))
    }

    fn csrf(&self) -> Result<&str, RequestError> {
        self.auth()?
            .csrf()
            .ok_or_else(|| RequestError::Unavailable("当前登录缺少操作凭据，请重新登录。".into()))
    }

    fn write_credentials(&self) -> Result<(&HeaderValue, &str), RequestError> {
        let csrf = self.csrf()?;
        let cookie = self
            .cookie
            .as_ref()
            .ok_or_else(|| RequestError::Unavailable("当前登录缺少操作凭据，请重新登录。".into()))?;
        Ok((cookie, csrf))
    }

    fn get<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<T, RequestError> {
        self.get_for(endpoint, SPACE, query)
    }

    fn get_for<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        referer: &str,
        query: &[(&str, &str)],
    ) -> Result<T, RequestError> {
        let response = self.get_response(endpoint, referer, query, false)?;
        response_data(response)
    }

    fn get_app<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<T, RequestError> {
        let response = self.get_response(endpoint, SITE, query, true)?;
        response_data(response)
    }

    fn get_response<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        referer: &str,
        query: &[(&str, &str)],
        app: bool,
    ) -> Result<T, RequestError> {
        let app_host = endpoint.starts_with("https://app.bilibili.com/");
        let mut request = self
            .api
            .transport
            .get(endpoint_url(endpoint))
            .no_redirect()
            .header(header::REFERER, referer)
            .header(header::ACCEPT, "application/json");
        request = if app_host {
            let access = self.session.as_ref().and_then(Session::access_key);
            let params =
                sign_app_query(query.iter().copied().chain(access.map(|key| ("access_key", key))))?;
            request.query_pairs(params)
        } else {
            request.query_pairs(query.iter().copied())
        };
        if app {
            request = request
                .header("bili-http-engine", "cronet")
                .header("env", "prod")
                .header("app-key", "android64")
                .header("x-bili-aurora-zone", "sh001")
                .header(header::USER_AGENT, APP_USER_AGENT);
        } else if referer.starts_with(SPACE) {
            request = request.header(header::ORIGIN, SPACE);
        }
        if !app_host && let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        request.call().map_err(http_error)?.read_json().map_err(http_error)
    }

    fn get_wbi<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        referer: &str,
        query: impl IntoIterator<Item = (&'static str, String)>,
    ) -> Result<T, RequestError> {
        let query = self.api.sign_wbi_query(query, self.cookie.as_ref())?;
        let query: Vec<_> = query.iter().map(|(&name, value)| (name, value.as_str())).collect();
        self.get_for(endpoint, referer, &query)
    }
}

fn endpoint_url(endpoint: &str) -> String {
    if endpoint.starts_with('/') {
        format!("{API}{endpoint}")
    } else {
        endpoint.into()
    }
}

fn checked<T>(response: Envelope<T>) -> Result<Option<T>, RequestError> {
    if response.code == 0 {
        Ok(response.data)
    } else {
        Err(api_error(response.code, response.message))
    }
}

fn response_data<T>(response: Envelope<T>) -> Result<T, RequestError> {
    response.into_data()
}

impl SpaceSession for SpaceClient {
    fn relationship(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<Relationship, RequestError> {
        Self::relationship(self, owner, target)
    }

    fn followed_by(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<bool, RequestError> {
        Self::followed_by(self, owner, target)
    }

    fn relation_list(
        &self,
        target: &RelationList,
        page: NonZeroU64,
    ) -> Result<RelationPage, RequestError> {
        Self::relation_list(self, target, page)
    }

    fn relationship_counts(&self, uid: NonZeroU64) -> Result<(u64, u64), RequestError> {
        Self::relationship_counts(self, uid)
    }

    fn follow_groups(&self, owner: NonZeroU64) -> Result<Vec<FollowGroup>, RequestError> {
        Self::follow_groups(self, owner)
    }

    fn edit_relations(&self, owner: NonZeroU64, edit: RelationEdit) -> Result<(), RequestError> {
        Self::edit_relations(self, owner, edit)
    }

    fn edit_connections(
        &self,
        owner: NonZeroU64,
        edit: ConnectionEdit,
        targets: BTreeSet<NonZeroU64>,
    ) -> Result<RelationBatchResult, RequestError> {
        Self::edit_connections(self, owner, edit, targets)
    }

    fn dynamic_posts(
        &self,
        uid: NonZeroU64,
        keyword: &str,
        page: u64,
        offset: Option<&str>,
        filter: app_core::dynamics::Source,
    ) -> Result<app_core::dynamics::FeedPage, RequestError> {
        self.dynamics(uid, keyword, page, offset.unwrap_or_default(), filter)
    }
    fn content(
        &self,
        uid: NonZeroU64,
        kind: ContentKind,
        keyword: &str,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError> {
        Self::content(self, uid, kind, keyword, cursor)
    }

    fn collection(
        &self,
        uid: NonZeroU64,
        id: CollectionId,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError> {
        Self::collection(self, uid, id, cursor)
    }

    fn favorite_season(
        &self,
        owner: NonZeroU64,
        id: NonZeroU64,
        page: u64,
    ) -> Result<FavoritePage, RequestError> {
        Self::favorite_season(self, owner, id, page)
    }

    fn profile(&self, uid: NonZeroU64) -> Result<Profile, RequestError> {
        Self::profile(self, uid)
    }

    fn mine_profile(&self) -> Result<Profile, RequestError> {
        Self::mine_profile(self)
    }

    fn mine_banner(&self) -> Result<Option<String>, RequestError> {
        Self::mine_banner(self)
    }

    fn mine_dynamic_count(&self) -> Result<u64, RequestError> {
        Self::mine_dynamic_count(self)
    }

    fn medals(&self, uid: NonZeroU64) -> Result<Vec<Medal>, RequestError> {
        Self::medals(self, uid)
    }

    fn uid(&self) -> Option<NonZeroU64> {
        self.session.as_ref().map(|session| session.account().mid)
    }
}
