use crate::{
    RequestError,
    comments::{Content, Subject, SubjectKind},
    dynamics::{AlbumId, DynamicId, Person},
    links::{PageOrigin, is_main_host, number as path_id, page_path},
    messages::{ShareCard, ShareSource},
    video::VideoAccount,
};
use http::HeaderValue;
use std::num::NonZeroU64;
use url::Url;
mod body;
pub use body::{ArticleBlock, ArticleImage, ArticleSpan, TextKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ArticleSource {
    Read(NonZeroU64),
    Opus(NonZeroU64),
}

impl ArticleSource {
    pub fn from_url(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "https" | "http")
            || !is_main_host(url.host_str()?)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return None;
        }
        let path = page_path(url.path().trim_matches('/'));
        if path == "note-app/view" {
            return url.query_pairs().find_map(|(key, value)| {
                if key == "cvid" {
                    path_id(&value).map(Self::Read)
                } else {
                    None
                }
            });
        }
        if let Some(id) = path.strip_prefix("read/cv") {
            return Some(Self::Read(path_id(id)?));
        }
        Some(Self::Opus(path_id(path.strip_prefix("opus/")?)?))
    }

    pub fn url(self) -> Url {
        match self {
            Self::Read(id) => PageOrigin::Web.with_path(&format!("read/cv{id}")),
            Self::Opus(id) => DynamicId(id).url(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Article {
    pub source: ArticleSource,
    pub title: Option<String>,
    pub author: Option<Person>,
    pub published: Option<String>,
    pub blocks: Vec<ArticleBlock>,
    pub dynamic: Option<DynamicId>,
    pub subject: Option<Subject>,
    pub album_id: Option<AlbumId>,
    pub comments: Option<u64>,
    pub comments_closed: bool,
    pub likes: Option<Toggle>,
    pub favorites: Option<Toggle>,
    pub forwards: Option<u64>,
    pub cover: Option<String>,
    pub summary: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Toggle {
    pub active: bool,
    pub count: Option<u64>,
}

impl Toggle {
    pub fn toggle(&mut self) {
        self.active = !self.active;
        self.count = self.count.map(|count| {
            if self.active {
                count.saturating_add(1)
            } else {
                count.saturating_sub(1)
            }
        });
    }
}

impl Article {
    fn content_title(&self) -> &str {
        self.title.as_deref().unwrap_or(match self.source {
            ArticleSource::Read(_) => "专栏",
            ArticleSource::Opus(_) => "图文",
        })
    }

    pub fn display_title(&self) -> String {
        if self.title.is_some() || matches!(self.source, ArticleSource::Read(_)) {
            return self.content_title().to_owned();
        }
        if let Some(author) = &self.author {
            let name = author.name.trim();
            if !name.is_empty() && name != author.id.to_string() {
                return format!("{name} 的动态");
            }
        }
        "动态详情".into()
    }

    pub fn comment_content(&self) -> Option<Content> {
        Some(Content {
            subject: self.subject?,
            title: self.content_title().to_owned(),
            owner: self.author.as_ref().map(|author| author.id),
            description: self.summary.clone(),
            episodes: Vec::new(),
            emotes: Default::default(),
        })
    }

    pub fn column_id(&self) -> Option<NonZeroU64> {
        self.subject
            .filter(|subject| subject.kind == SubjectKind::Article)
            .map(|subject| subject.oid)
    }

    pub fn share_card(&self) -> Option<ShareCard> {
        let (source, title) = match self.subject {
            Some(Subject { kind: SubjectKind::Album, .. }) => (
                ShareSource::Album { id: self.album_id?, author: self.author.clone()? },
                if self.summary.is_empty() {
                    self.content_title().to_owned()
                } else {
                    self.summary.clone()
                },
            ),
            _ => (
                self.column_id().map_or(ShareSource::Dynamic, ShareSource::Article),
                self.content_title().to_owned(),
            ),
        };
        Some(ShareCard {
            title,
            description: self.summary.clone(),
            cover: self.cover.clone(),
            url: self.source.url().to_string(),
            source,
        })
    }
}

pub trait Articles {
    fn article(
        &self,
        source: ArticleSource,
        cookie: Option<&HeaderValue>,
    ) -> Result<Article, RequestError>;

    fn set_article_favorite(
        &self,
        source: ArticleSource,
        favorite: bool,
        account: &VideoAccount<'_>,
    ) -> Result<(), RequestError>;
}
