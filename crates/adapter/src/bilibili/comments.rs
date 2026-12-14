pub(crate) use app_core::comments::*;
mod response;

use std::{
    num::{NonZeroU32, NonZeroU64},
    path::Path,
};

use serde::Deserialize;

use serde_json::{Value, json};

use reqwest::{
    blocking::{Response, multipart::Form},
    header::{self, HeaderValue},
};

use crate::bilibili::network::{HttpError, ResponseRead};

use self::response::{album, article, dynamic, emote_packages, list, number, page, picture, reply};

use super::{API, Api, Envelope, RequestError, SITE, api_error, http_error};

impl Api {
    pub(super) fn upload_picture(
        &self,
        path: &Path,
        account: &CommentAccount,
        business: &str,
    ) -> Result<Picture, RequestError> {
        let csrf = csrf(account)?;
        if !path.is_file() {
            return Err(RequestError::Unavailable("请选择本地图片文件。".into()));
        }
        let form = Form::new()
            .text("category", "daily")
            .text("biz", business.to_owned())
            .text("csrf", csrf.to_owned())
            .file("file_up", path)
            .map_err(|error| RequestError::Unavailable(format!("无法打开图片（{error}）。")))?;
        let response = self
            .transport
            .post(format!("{API}/x/dynamic/feed/draw/upload_bfs"))
            .header(header::COOKIE, &account.cookie)
            .header(header::ORIGIN, "https://www.bilibili.com")
            .header(header::REFERER, SITE)
            .header(header::ACCEPT, "application/json")
            .send_multipart(form);
        let envelope = comment_response(response)?;
        picture(&required_data(envelope)?, "image").ok_or_else(missing_data)
    }

    fn comment_dynamic(
        &self,
        id: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Content, RequestError> {
        let mut request = self
            .transport
            .get(format!("{SITE}opus/{id}"))
            .no_redirect()
            .header(header::REFERER, SITE)
            .header(header::ACCEPT, "text/html");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let html = checked_response(request.call())?
            .read_text(8 * 1024 * 1024)
            .map_err(http_error)?;
        dynamic(&html, id)
    }

    fn comment_get(
        &self,
        endpoint: &str,
        params: impl IntoIterator<Item = (&'static str, String)>,
        referer: &str,
        cookie: Option<&HeaderValue>,
    ) -> Result<Value, RequestError> {
        let mut request = self
            .transport
            .get(format!("{API}{endpoint}"))
            .no_redirect()
            .query_pairs(params)
            .header(header::REFERER, referer)
            .header(header::ACCEPT, "application/json");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        comment_response(request.call())
    }

    fn comment_post(
        &self,
        endpoint: &str,
        mut fields: Vec<(&'static str, String)>,
        account: &CommentAccount,
    ) -> Result<Value, RequestError> {
        fields.push(("csrf", csrf(account)?.into()));
        let envelope = comment_response(
            self.transport
                .post(format!("{API}{endpoint}"))
                .header(header::COOKIE, &account.cookie)
                .header(header::ORIGIN, "https://www.bilibili.com")
                .header(header::REFERER, SITE)
                .header(header::ACCEPT, "application/json")
                .send_form(fields),
        )?;
        checked(&envelope)?;
        Ok(envelope)
    }
}

impl Comments for Api {
    fn comment_content(
        &self,
        source: Source,
        cookie: Option<&HeaderValue>,
    ) -> Result<Content, RequestError> {
        match source {
            Source::Episode(id) | Source::Season(id) => {
                let (key, prefix, episode) = match source {
                    Source::Episode(_) => ("ep_id", "ep", Some(id)),
                    _ => ("season_id", "ss", None),
                };
                let referer = format!("{SITE}bangumi/play/{prefix}{id}");
                let envelope =
                    self.comment_get("/pgc/view/web/season", [(key, id.to_string())], &referer, cookie)?;
                album(&data(envelope, "result")?, episode)
            }
            Source::Media(id) => {
                let referer = format!("{SITE}bangumi/media/md{id}");
                let envelope = self.comment_get(
                    "/pgc/review/user",
                    [("media_id", id.to_string())],
                    &referer,
                    cookie,
                )?;
                let result = data(envelope, "result")?;
                let season = number(&result["media"]["season_id"])
                    .and_then(NonZeroU64::new)
                    .ok_or_else(episodes_unavailable)?;
                self.comment_content(Source::Season(season), cookie)
            }
            Source::Dynamic(id) => self.comment_dynamic(id, cookie),
            Source::Article(id) => {
                let referer = format!("{SITE}read/cv{id}");
                let envelope = self.comment_get(
                    "/x/article/viewinfo",
                    [
                        ("id", id.to_string()),
                        ("mobi_app", "pc".into()),
                        ("from", "web".into()),
                        ("gaia_source", "main_web".into()),
                    ],
                    &referer,
                    cookie,
                )?;
                Ok(article(&required_data(envelope)?, id))
            }
        }
    }

    fn comments(
        &self,
        subject: Subject,
        sort: Sort,
        offset: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Page, RequestError> {
        let mode = match sort {
            Sort::Hot => "3",
            Sort::New => "2",
        };
        let params = subject_params(subject).into_iter().chain([
            ("mode", mode.into()),
            ("plat", "1".into()),
            ("seek_rpid", "0".into()),
            ("pagination_str", json!({"offset": offset.unwrap_or_default()}).to_string()),
            ("web_location", "1315875".into()),
        ]);
        let params = self.sign_wbi_query(params, cookie)?;
        let envelope = self.comment_get("/x/v2/reply/wbi/main", params, SITE, cookie)?;
        Ok(page(&required_data(envelope)?, offset))
    }

    fn comment_at(
        &self,
        subject: Subject,
        id: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Comment, RequestError> {
        let params = subject_params(subject)
            .into_iter()
            .chain([("root", id.to_string()), ("rpid", id.to_string())]);
        let envelope = self.comment_get("/x/v2/reply/detail", params, SITE, cookie)?;
        let value = required_data(envelope)?;
        let root = &value["root"];
        reply(root)
            .filter(|reply| reply.id == id && (cookie.is_some() || root["invisible"] != true))
            .ok_or_else(comment_unavailable)
    }

    fn replies(
        &self,
        subject: Subject,
        root: NonZeroU64,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<Replies, RequestError> {
        let params = subject_params(subject).into_iter().chain([
            ("root", root.to_string()),
            ("pn", page.to_string()),
            ("ps", REPLY_PAGE_SIZE.to_string()),
        ]);
        let envelope = self.comment_get("/x/v2/reply/reply", params, SITE, cookie)?;
        let value = required_data(envelope)?;
        let requested_root = root;
        let mut root = reply(&value["root"]).ok_or_else(comment_unavailable)?;
        if root.id != requested_root {
            return Err(RequestError::InvalidResponse("回复与原评论不匹配。".into()));
        }
        let items: Vec<_> = list(&value["replies"]).iter().filter_map(reply).collect();
        let pagination = &value["page"];
        let current = number(&pagination["num"]).unwrap_or(u64::from(page.get()));
        let size = number(&pagination["size"]).unwrap_or(u64::from(REPLY_PAGE_SIZE));
        let count = number(&pagination["count"]).unwrap_or(root.reply_count);
        root.reply_count = count;
        if current != u64::from(page.get()) || size == 0 {
            return Err(RequestError::InvalidResponse("回复分页信息有误。".into()));
        }
        let next = (!items.is_empty() && current.saturating_mul(size) < count)
            .then(|| page.checked_add(1))
            .flatten();
        Ok(Replies { root, items, next })
    }

    fn comment_emote_packages(
        &self,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<EmotePackage>, RequestError> {
        let signed_in = cookie.and_then(|cookie| cookie.to_str().ok()).is_some_and(|cookie| {
            cookie
                .split(';')
                .any(|field| field.trim_start().starts_with("SESSDATA="))
        });
        if signed_in {
            let panel = required_data(self.comment_get(
                "/x/emote/user/panel/web",
                [("business", "reply".into()), ("web_location", "333.1245".into())],
                SITE,
                cookie,
            )?)?;
            if panel.get("packages") != Some(&Value::Null) {
                return emote_packages(&panel);
            }
        }
        const DEFAULT_PACKAGES: [u64; 4] = [1, 53, 2, 4];
        let ids = DEFAULT_PACKAGES.map(|id| id.to_string()).join(",");
        let mut data = required_data(self.comment_get(
            "/x/emote/package",
            [("business", "reply".into()), ("ids", ids)],
            SITE,
            cookie,
        )?)?;
        if let Some(packages) = data.get_mut("packages").and_then(Value::as_array_mut) {
            packages.sort_by_key(|package| {
                let id = number(&package["id"]);
                DEFAULT_PACKAGES
                    .iter()
                    .position(|&value| Some(value) == id)
                    .unwrap_or(usize::MAX)
            });
        }
        emote_packages(&data)
    }

    fn post_comment(
        &self,
        subject: Subject,
        draft: NewComment,
        account: &CommentAccount,
    ) -> Result<Option<Comment>, RequestError> {
        let mut fields = Vec::from(subject_params(subject));
        fields.push(("message", draft.message));
        if let Some((root, parent)) = draft.reply_to {
            fields.extend([("root", root.to_string()), ("parent", parent.to_string())]);
        }
        if !draft.pictures.is_empty() {
            let pictures: Vec<_> = draft
                .pictures
                .into_iter()
                .map(|picture| {
                    json!({
                        "img_src": picture.url,
                        "img_width": picture.width,
                        "img_height": picture.height,
                    })
                })
                .collect();
            fields.push(("pictures", json!(pictures).to_string()));
        }
        if !draft.mentions.is_empty() {
            fields.push(("at_name_to_mid", json!(draft.mentions).to_string()));
        }
        let envelope = self.comment_post("/x/v2/reply/add", fields, account)?;
        Ok(reply(&envelope["data"]["reply"]))
    }

    fn upload_comment_picture(
        &self,
        path: &Path,
        account: &CommentAccount,
    ) -> Result<Picture, RequestError> {
        self.upload_picture(path, account, "new_dyn")
    }

    fn comment_action(
        &self,
        subject: Subject,
        id: NonZeroU64,
        action: Action,
        account: &CommentAccount,
    ) -> Result<(), RequestError> {
        let mut fields = Vec::from(subject_params(subject));
        fields.push(("rpid", id.to_string()));
        let endpoint = match action {
            Action::Vote { previous, next } if previous == next => return Ok(()),
            Action::Vote { previous, next } => {
                let target = if next == Vote::None { previous } else { next };
                fields.push(("action", u8::from(next != Vote::None).to_string()));
                match target {
                    Vote::Like => "/x/v2/reply/action",
                    Vote::Dislike => "/x/v2/reply/hate",
                    Vote::None => return Ok(()),
                }
            }
            Action::Delete => "/x/v2/reply/del",
            Action::Pin(pinned) => {
                fields.push(("action", u8::from(pinned).to_string()));
                "/x/v2/reply/top"
            }
            Action::Report { reason, detail } => {
                fields.extend([
                    ("reason", reason.to_string()),
                    ("content", detail),
                    ("add_blacklist", "false".into()),
                    ("scene", "main".into()),
                    ("platform", "web".into()),
                    ("gaia_source", "main_web".into()),
                ]);
                "/x/v2/reply/report"
            }
        };
        self.comment_post(endpoint, fields, account).map(|_| ())
    }
}

const VIDEO_SUBJECT: u32 = 1;
const ALBUM_SUBJECT: u32 = 11;
const ARTICLE_SUBJECT: u32 = 12;

pub(super) fn subject_kind(code: u32) -> SubjectKind {
    match code {
        VIDEO_SUBJECT => SubjectKind::Video,
        ALBUM_SUBJECT => SubjectKind::Album,
        ARTICLE_SUBJECT => SubjectKind::Article,
        code => SubjectKind::Other(code),
    }
}

fn subject_params(subject: Subject) -> [(&'static str, String); 2] {
    let kind = match subject.kind {
        SubjectKind::Video => VIDEO_SUBJECT,
        SubjectKind::Album => ALBUM_SUBJECT,
        SubjectKind::Article => ARTICLE_SUBJECT,
        SubjectKind::Other(code) => code,
    };
    [("type", kind.to_string()), ("oid", subject.oid.to_string())]
}

fn csrf(account: &CommentAccount) -> Result<&str, RequestError> {
    if account.csrf.is_empty() {
        return Err(RequestError::Unavailable("当前登录缺少 CSRF 凭据，请重新登录。".into()));
    }
    Ok(&account.csrf)
}

fn comment_response(response: Result<Response, HttpError>) -> Result<Value, RequestError> {
    checked_response(response)?.read_json().map_err(http_error)
}

fn checked_response(response: Result<Response, HttpError>) -> Result<Response, RequestError> {
    let response = response.map_err(|error| match error {
        HttpError::StatusCode(401 | 403) => {
            RequestError::Retryable("哔哩哔哩限制了评论访问，请检查登录状态。".into())
        }
        _ => http_error(error),
    })?;
    if response.status().is_redirection() {
        return Err(RequestError::Retryable("哔哩哔哩重定向了评论请求。".into()));
    }
    Ok(response)
}

fn required_data(envelope: Value) -> Result<Value, RequestError> {
    data(envelope, "data")
}

fn data(mut envelope: Value, key: &str) -> Result<Value, RequestError> {
    checked(&envelope)?;
    envelope
        .get_mut(key)
        .filter(|value| !value.is_null())
        .map(Value::take)
        .ok_or_else(missing_data)
}

fn checked(envelope: &Value) -> Result<(), RequestError> {
    let status = Envelope::<serde::de::IgnoredAny>::deserialize(envelope).map_err(|_| missing_data())?;
    match status.code {
        0 => Ok(()),
        12006 | 12089 => Err(comment_unavailable()),
        12061 => Err(RequestError::Unavailable("UP主已关闭评论区".into())),
        -403 => Err(RequestError::Retryable("哔哩哔哩限制了评论访问。".into())),
        code => Err(api_error(code, status.message)),
    }
}

fn episodes_unavailable() -> RequestError {
    RequestError::Unavailable("暂无可用的分集评论".into())
}

fn comment_unavailable() -> RequestError {
    RequestError::Unavailable("该评论已不可用".into())
}

fn missing_data() -> RequestError {
    RequestError::InvalidResponse("哔哩哔哩未返回所需的评论数据。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_comments_show_only_the_reason() {
        let error = required_data(json!({ "code": 12061, "message": "UP主已关闭评论区" })).unwrap_err();
        assert!(!error.can_retry());
        assert_eq!(error.to_string(), "UP主已关闭评论区");
    }

    #[test]
    fn a_missing_comment_is_distinct_from_denied_requests() {
        for code in [12006, 12089] {
            assert!(matches!(
                required_data(json!({ "code": code })),
                Err(RequestError::Unavailable(_))
            ));
        }
        assert!(matches!(required_data(json!({ "code": -101 })), Err(RequestError::SignIn(_))));
        for code in [-352, -403] {
            assert!(matches!(
                required_data(json!({ "code": code })),
                Err(RequestError::Retryable(_))
            ));
        }
    }
}
