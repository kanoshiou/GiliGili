mod mentions;
pub use mentions::{mention_ranges, only_mentions, reaches_mention_limit};
mod window;
pub use window::{REPLY_PAGE_SIZE, ReplyWindow};

use crate::{
    RequestError,
    dynamics::AlbumId,
    links::{is_main_host, number as path_id, page_path},
};
use http::HeaderValue;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
    num::{NonZeroU32, NonZeroU64},
    path::Path,
};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Subject {
    pub kind: SubjectKind,
    pub oid: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SubjectKind {
    Video,
    Album,
    Article,
    Other(u32),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Hot,
    New,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Vote {
    #[default]
    None,
    Like,
    Dislike,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pin {
    Owner,
    Platform,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub id: NonZeroU64,
    pub root: Option<NonZeroU64>,
    pub parent: Option<NonZeroU64>,
    pub author: Author,
    pub message: String,
    pub posted_at: u64,
    pub ip_location: Option<String>,
    pub likes: u64,
    pub vote: Vote,
    pub reply_count: u64,
    pub pictures: Vec<Picture>,
    pub emotes: BTreeMap<String, Emote>,
    pub mentions: BTreeMap<String, NonZeroU64>,
    pub links: BTreeMap<String, CommentLink>,
    pub folded: bool,
    pub pin: Option<Pin>,
    pub author_liked: bool,
    pub commercial: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommentLink {
    pub url: Url,
    pub title: Option<String>,
    pub icon: Option<String>,
    pub kind: CommentLinkKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentLinkKind {
    Regular,
    WordSearch { match_once: bool },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Author {
    pub id: Option<NonZeroU64>,
    pub name: String,
    pub avatar: Option<String>,
    pub level: Option<u32>,
    pub vip: bool,
    pub verified: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Picture {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub motion: Option<Url>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Emote {
    pub token: String,
    pub url: String,
    pub label: String,
    pub size: EmoteSize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmoteSize {
    Small,
    Large,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EmoteChoice {
    Image(Emote),
    Text(String),
}

#[derive(Debug, Eq, PartialEq)]
pub struct EmotePackage {
    pub name: String,
    pub cover: Option<String>,
    pub items: Vec<EmoteChoice>,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub items: Vec<Comment>,
    pub next: Option<String>,
    pub total: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Replies {
    pub root: Comment,
    pub items: Vec<Comment>,
    pub next: Option<NonZeroU32>,
}

impl Sort {
    pub fn sort_replies(self, replies: &mut [Comment]) {
        replies.sort_by_key(|reply| self.reply_order(reply));
    }

    pub fn reply_order(self, reply: &Comment) -> Reverse<(u64, u64, NonZeroU64)> {
        let likes = match self {
            Self::Hot => reply.likes,
            Self::New => 0,
        };
        Reverse((likes, reply.posted_at, reply.id))
    }
}

pub struct ReplyExport {
    root: NonZeroU64,
    replies: Vec<Comment>,
    next: Option<NonZeroU32>,
    pages_fetched: usize,
}

impl ReplyExport {
    pub const QUICK_LIMIT: u64 = 30;
    pub const LIMIT: usize = 100;
    const REQUEST_LIMIT: usize = 10;

    pub fn new(root: &Comment, loaded: Option<&Replies>) -> Self {
        let (replies, next) = match loaded {
            Some(loaded) => (loaded.items.clone(), loaded.next),
            None => (Vec::new(), (root.reply_count > 0).then_some(NonZeroU32::MIN)),
        };
        Self { root: root.id, replies, next, pages_fetched: 0 }
    }

    pub fn next_page(&self) -> Result<Option<NonZeroU32>, RequestError> {
        if self.loaded_count() >= Self::LIMIT || self.next.is_none() {
            return Ok(None);
        }
        if self.pages_fetched >= Self::REQUEST_LIMIT {
            return Err(RequestError::Retryable("回复分页已达到导出请求上限。".into()));
        }
        Ok(self.next)
    }

    pub fn receive(&mut self, page: NonZeroU32, replies: Replies) -> Result<(), RequestError> {
        if self.next != Some(page)
            || replies.root.id != self.root
            || replies.next.is_some_and(|next| next <= page)
        {
            return Err(RequestError::InvalidResponse("回复分页有误。".into()));
        }
        let mut seen: HashSet<_> = self.replies.iter().map(|reply| reply.id).collect();
        let remaining = Self::LIMIT.saturating_sub(self.replies.len());
        self.replies.extend(
            replies
                .items
                .into_iter()
                .filter(|reply| reply.id != self.root && seen.insert(reply.id))
                .take(remaining),
        );
        self.next = replies.next;
        self.pages_fetched += 1;
        Ok(())
    }

    pub fn loaded_count(&self) -> usize {
        self.replies.len()
    }

    pub fn into_rows(self, sort: Sort, mut visible: impl FnMut(&Comment) -> bool) -> Vec<Comment> {
        let mut replies = self.replies;
        replies.retain(|row| visible(row));
        sort.sort_replies(&mut replies);
        replies.truncate(Self::LIMIT);
        replies
    }
}

#[cfg(test)]
mod reply_export_tests {
    use super::*;

    fn comment(id: u64, reply_count: u64) -> Comment {
        Comment {
            id: NonZeroU64::new(id).unwrap(),
            root: None,
            parent: None,
            author: Author::default(),
            message: String::new(),
            posted_at: id,
            ip_location: None,
            likes: 200u64.saturating_sub(id),
            vote: Vote::None,
            reply_count,
            pictures: Vec::new(),
            emotes: BTreeMap::new(),
            mentions: BTreeMap::new(),
            links: BTreeMap::new(),
            folded: false,
            pin: None,
            author_liked: false,
            commercial: false,
        }
    }

    #[test]
    fn time_window_bounds_storage_and_reloads_in_both_directions() {
        let page = |number: u32| {
            let start = u64::from(number - 1) * u64::from(REPLY_PAGE_SIZE) + 2;
            Replies {
                root: comment(1, 2000),
                items: (start..start + u64::from(REPLY_PAGE_SIZE))
                    .rev()
                    .map(|id| comment(id, 0))
                    .collect(),
                next: NonZeroU32::new(number + 1),
            }
        };
        let mut window = ReplyWindow::new(NonZeroU32::MIN, page(1));
        for n in 2..=100 {
            window.extend(window.replies.next.unwrap(), page(n), false);
        }
        let count = window.replies.items.len();
        assert!(count < 2000);
        assert_eq!(window.start() + count, 2000);
        assert!(!window.contains(NonZeroU64::new(2).unwrap()));
        while let Some(n) = window.previous() {
            window.extend(n, page(n.get()), false);
            assert_eq!(window.replies.items.len(), count);
        }
        assert_eq!(window.start(), 0);
        assert!(
            window
                .replies
                .items
                .iter()
                .enumerate()
                .all(|(ix, row)| row.id.get() == ix as u64 + 2)
        );
        assert_eq!(window.replies.next, ReplyWindow::page_at(count));
    }

    #[test]
    fn posted_replies_on_an_empty_last_page_are_evicted_and_can_be_reloaded() {
        let empty = || Replies { root: comment(1, 2), items: Vec::new(), next: None };
        let mut window = ReplyWindow::new(NonZeroU32::MAX, empty());
        let posted = comment(2, 0);
        window.insert_posted(posted.clone());
        window.insert_posted(posted.clone());
        let removed = comment(3, 0);
        let removed_id = removed.id;
        window.insert_posted(removed);
        window.remove(removed_id);
        for _ in 0..window::WINDOW_PAGES {
            window.extend(NonZeroU32::MAX, empty(), false);
        }
        assert_eq!(window.replies.items, std::slice::from_ref(&posted));
        for _ in 0..window::WINDOW_PAGES {
            let Some(previous) = window.previous() else { break };
            window.extend(previous, empty(), false);
        }
        assert_eq!(window.replies.next, Some(NonZeroU32::MAX));
        assert!(window.replies.items.is_empty());
        assert!(!window.contains(posted.id));
        window.extend(NonZeroU32::MAX, Replies { items: vec![posted.clone()], ..empty() }, false);
        assert_eq!(window.replies.items, [posted]);
        assert_eq!(window.replies.next, None);
    }

    #[test]
    fn limiting_retained_pages_resumes_at_the_first_discarded_page() {
        let replies = |page: NonZeroU32| Replies {
            root: comment(1, 100),
            items: vec![comment(u64::from(page.get()) + 1, 0)],
            next: page.checked_add(2),
        };
        let mut window = ReplyWindow::new(NonZeroU32::MIN, replies(NonZeroU32::MIN));
        for _ in 0..window::WINDOW_PAGES * 2 {
            let Some(page) = window.replies.next else { break };
            window.extend(page, replies(page), true);
        }
        let mut loaded = window.replies.items.clone();
        let discarded = loaded.split_off(window::WINDOW_PAGES);
        window.limit_to_first_window();
        assert_eq!(window.replies.items, loaded);
        assert!(discarded.iter().all(|row| !window.contains(row.id)));
        assert_eq!(
            window.replies.next,
            NonZeroU32::MIN.checked_add(2 * window::WINDOW_PAGES as u32)
        );
    }

    #[test]
    fn resumes_loaded_replies_without_duplicates_or_reordering_the_view() {
        let root = comment(1, 3);
        let page = NonZeroU32::new(2).unwrap();
        let loaded = Replies {
            root: root.clone(),
            items: vec![comment(3, 0), comment(4, 0)],
            next: Some(page),
        };
        let mut export = ReplyExport::new(&root, Some(&loaded));
        assert_eq!(export.next_page().unwrap(), Some(page));
        export
            .receive(
                page,
                Replies {
                    root,
                    items: vec![comment(2, 0), comment(3, 0), comment(2, 0)],
                    next: None,
                },
            )
            .unwrap();
        assert_eq!(export.next_page().unwrap(), None);
        let rows = export.into_rows(Sort::New, |reply| reply.id.get() != 3);
        assert_eq!(rows.iter().map(|reply| reply.id.get()).collect::<Vec<_>>(), [4, 2]);
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.next, Some(page));
    }

    #[test]
    fn caps_export_after_sorting_loaded_replies() {
        let root = comment(1, 150);
        let loaded = Replies {
            root: root.clone(),
            items: (2..=151).rev().map(|id| comment(id, 0)).collect(),
            next: NonZeroU32::new(9),
        };
        let export = ReplyExport::new(&root, Some(&loaded));
        assert_eq!(export.next_page().unwrap(), None);
        let rows = export.into_rows(Sort::Hot, |_| true);
        assert_eq!(rows.len(), ReplyExport::LIMIT);
        assert_eq!(rows.first().unwrap().id.get(), 2);
        assert_eq!(rows.last().unwrap().id.get(), 101);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Episode(NonZeroU64),
    Season(NonZeroU64),
    Media(NonZeroU64),
    Dynamic(NonZeroU64),
    Article(NonZeroU64),
}

impl Source {
    pub fn from_url(url: &Url) -> Option<Self> {
        let host = url.host_str()?;
        let path = url.path().trim_matches('/');
        if host == "t.bilibili.com" {
            return path_id(path)
                .filter(|_| AlbumId::from_url(url).is_none())
                .map(Self::Dynamic);
        }
        if !is_main_host(host) {
            return None;
        }
        let (kind, id) = page_path(path).rsplit_once('/')?;
        match kind {
            "opus" | "dynamic" => path_id(id).map(Self::Dynamic),
            "read" => path_id(id.strip_prefix("cv")?).map(Self::Article),
            "bangumi/media" => path_id(id.strip_prefix("md")?).map(Self::Media),
            "bangumi/play" => {
                if let Some(id) = id.strip_prefix("ep") {
                    path_id(id).map(Self::Episode)
                } else {
                    path_id(id.strip_prefix("ss")?).map(Self::Season)
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Content {
    pub subject: Subject,
    pub title: String,
    pub owner: Option<NonZeroU64>,
    pub description: String,
    pub episodes: Vec<(NonZeroU64, String)>,
    pub emotes: BTreeMap<String, Emote>,
}

#[derive(Clone)]
pub struct CommentAccount {
    pub cookie: HeaderValue,
    pub csrf: String,
}

#[derive(Clone, Debug, Default)]
pub struct NewComment {
    pub message: String,
    pub reply_to: Option<(NonZeroU64, NonZeroU64)>,
    pub pictures: Vec<Picture>,
    pub mentions: BTreeMap<String, NonZeroU64>,
}

#[derive(Clone, Debug)]
pub enum Action {
    Vote { previous: Vote, next: Vote },
    Delete,
    Pin(bool),
    Report { reason: u32, detail: String },
}

pub trait Comments {
    fn comment_content(
        &self,
        source: Source,
        cookie: Option<&HeaderValue>,
    ) -> Result<Content, RequestError>;

    fn comments(
        &self,
        subject: Subject,
        sort: Sort,
        offset: Option<&str>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Page, RequestError>;

    fn comment_at(
        &self,
        subject: Subject,
        id: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Comment, RequestError>;

    fn replies(
        &self,
        subject: Subject,
        root: NonZeroU64,
        page: NonZeroU32,
        cookie: Option<&HeaderValue>,
    ) -> Result<Replies, RequestError>;

    fn comment_emote_packages(
        &self,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<EmotePackage>, RequestError>;

    fn comment_emotes(&self, cookie: Option<&HeaderValue>) -> Result<Vec<Emote>, RequestError> {
        let mut seen = HashSet::new();
        Ok(self
            .comment_emote_packages(cookie)?
            .into_iter()
            .flat_map(|package| package.items)
            .filter_map(|item| match item {
                EmoteChoice::Image(emote) if seen.insert(emote.token.clone()) => Some(emote),
                _ => None,
            })
            .collect())
    }

    fn post_comment(
        &self,
        subject: Subject,
        draft: NewComment,
        account: &CommentAccount,
    ) -> Result<Option<Comment>, RequestError>;

    fn upload_comment_picture(
        &self,
        path: &Path,
        account: &CommentAccount,
    ) -> Result<Picture, RequestError>;

    fn comment_action(
        &self,
        subject: Subject,
        id: NonZeroU64,
        action: Action,
        account: &CommentAccount,
    ) -> Result<(), RequestError>;
}
