use ui_core::network::{Priority, ReadExecutor};
use std::{
    collections::{HashSet, VecDeque},
    num::NonZeroU64,
    time::{Duration, Instant},
};

use app_core::{
    RequestError,
    dynamics::{DynamicId, FeedItem, FeedPage, FollowedAuthor, Page, Source},
    snapshots::{self, SnapshotStore},
};
use gpui_kit::{Context, Entity, ScrollStrategy, Task, base::VirtualListScrollHandle};

use ui_core::snapshot::LoadMode;
use ui_kit::ui::{feedback::Feedback};

use super::{Body, DynamicsView, FeedRow, FeedTab, Listing, PageError, Pages};

const FRESH_FOR: Duration = Duration::from_mins(3);
const RETAINED_FEEDS: usize = 5;

pub(super) struct Feed {
    owner: Option<NonZeroU64>,
    pub(super) tab: FeedTab,
    pub(super) active: FeedEntry,
    pub(super) followed: Pages<FollowedAuthor>,
    pub(super) followed_scroll: VirtualListScrollHandle,
    pub(super) followed_sizes: std::cell::OnceCell<std::rc::Rc<Vec<gpui_kit::Size<gpui_kit::Pixels>>>>,
    followed_head: Option<Page<FollowedAuthor>>,
    pub(super) followed_refresh: Option<Task<()>>,
    recent: VecDeque<FeedEntry>,
}

impl Feed {
    pub(super) fn new(tab: FeedTab, owner: Option<NonZeroU64>) -> Self {
        Self {
            owner,
            tab,
            active: FeedEntry::new(tab.source()),
            followed: Pages::default(),
            followed_scroll: VirtualListScrollHandle::new(),
            followed_sizes: Default::default(),
            followed_head: None,
            followed_refresh: None,
            recent: VecDeque::new(),
        }
    }

    pub(super) fn shows_followed(&self) -> bool {
        self.owner.is_some() && self.tab == FeedTab::All
    }

    pub(super) fn select_tab(&mut self, tab: FeedTab) -> bool {
        self.tab = tab;
        self.select(tab.source())
    }

    pub(super) fn scroll_reselected_feed(&self, tab: FeedTab, click_count: usize) -> bool {
        ui_kit::ui::browse::scroll_reselected_tab(
            tab == self.tab && self.active.listing.source == tab.source(),
            click_count,
            || {
                self.active.listing.viewport.state.scroll_to(Default::default());
            },
        )
    }

    pub(super) fn select_followed_author(&mut self, id: Option<NonZeroU64>) -> bool {
        if !self.shows_followed() {
            return false;
        }
        let Some(id) = id else {
            return self.select(Source::All);
        };
        let Some((index, author)) = self
            .followed
            .rows
            .iter_mut()
            .enumerate()
            .find(|(_, author)| author.person.id == id)
        else {
            return false;
        };
        author.has_update = false;
        self.followed_scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.select(Source::Followed(id))
    }

    pub(super) fn begin_followed(&mut self, mode: LoadMode, store: &dyn SnapshotStore) -> (bool, bool) {
        let Some(owner) = self.owner.filter(|_| self.shows_followed()) else {
            return (false, false);
        };
        if mode == LoadMode::Open && (self.followed_refresh.is_some() || self.followed.request.is_some())
        {
            return (false, false);
        }
        let (page, fetch) = mode.plan(|| snapshots::followed_authors(owner).read(store));
        let fetch = fetch && (mode == LoadMode::Refresh || page.is_some() || !self.followed.loaded);
        let hydrated =
            !self.followed.loaded && page.is_some_and(|page| self.replace_followed_head(page));
        (hydrated, fetch)
    }

    pub(super) fn replace_followed_head(&mut self, mut page: Page<FollowedAuthor>) -> bool {
        let mut seen = HashSet::new();
        page.items.retain(|author| seen.insert(author.person.id));
        if self.followed_head.as_ref() == Some(&page) {
            return false;
        }
        self.followed_sizes.take();
        self.followed = Pages {
            rows: page.items.clone(),
            next: page.next.clone(),
            loaded: true,
            ..Pages::default()
        };
        self.followed_head = Some(page);
        true
    }

    pub(super) fn receive_followed(
        &mut self,
        result: Result<Page<FollowedAuthor>, RequestError>,
        offset: Option<&str>,
    ) {
        let result = match (offset, result) {
            (None, Ok(page)) => {
                self.followed.request = None;
                self.followed.error = None;
                self.replace_followed_head(page);
                return;
            }
            (_, result) => result,
        };
        let Some(items) = self.followed.finish(result, offset) else {
            return;
        };
        self.followed_sizes.take();
        let rows = &mut self.followed.rows;
        let mut ids: HashSet<_> = rows.iter().map(|author| author.person.id).collect();
        rows.extend(items.into_iter().filter(|author| ids.insert(author.person.id)));
    }

    pub(super) fn set_owner(&mut self, owner: Option<NonZeroU64>) {
        if self.owner != owner {
            *self = Self::new(self.tab, owner);
        }
    }

    fn select(&mut self, source: Source) -> bool {
        if self.active.listing.source == source {
            return false;
        }
        let entry = self
            .recent
            .iter()
            .position(|entry| entry.listing.source == source)
            .and_then(|index| self.recent.remove(index))
            .unwrap_or_else(|| FeedEntry::new(source));
        self.recent.push_front(std::mem::replace(&mut self.active, entry));
        if self.recent.len() > RETAINED_FEEDS
            && let Some(oldest) = self
                .recent
                .iter()
                .rposition(|entry| entry.listing.source != Source::All)
        {
            self.recent.remove(oldest);
        }
        true
    }

    pub(super) fn entry_mut(&mut self, source: Source) -> Option<&mut FeedEntry> {
        self.entries_mut().find(|entry| entry.listing.source == source)
    }

    pub(super) fn entries_mut(&mut self) -> impl Iterator<Item = &mut FeedEntry> {
        std::iter::once(&mut self.active).chain(self.recent.iter_mut())
    }

    pub(super) fn invalidate(&mut self) {
        for entry in self.entries_mut() {
            entry.head.take();
            entry.listing.posts.request.take();
            entry.pending = None;
            entry.fetched_at = None;
            entry.checked_at = None;
            entry.refreshed_unchanged = None;
        }
    }
}

pub(super) struct FeedEntry {
    pub(super) listing: Listing,
    pub(super) refresh_error: Option<RequestError>,
    pub(super) refreshed_unchanged: Option<Entity<Feedback>>,
    fetched_at: Option<Instant>,
    checked_at: Option<Instant>,
    baseline: Option<String>,
    newest: Option<DynamicId>,
    pending: Option<PendingPage>,
    head: Option<HeadRequest>,
}

struct PendingPage {
    page: FeedPage,
    fetched_at: Instant,
}

enum HeadRequest {
    Loading { _task: Task<()> },
    Checking { _task: Task<()> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OnEntry {
    Keep,
    Load,
    Check,
}

impl FeedEntry {
    fn new(source: Source) -> Self {
        Self {
            listing: Listing::new(source),
            refresh_error: None,
            refreshed_unchanged: None,
            fetched_at: None,
            checked_at: None,
            baseline: None,
            newest: None,
            pending: None,
            head: None,
        }
    }

    fn on_entry(&self, now: Instant) -> OnEntry {
        if self.head.is_some()
            || self
                .fetched_at
                .max(self.checked_at)
                .is_some_and(|last| now.saturating_duration_since(last) < FRESH_FOR)
        {
            OnEntry::Keep
        } else if self.fetched_at.is_some() {
            OnEntry::Check
        } else {
            OnEntry::Load
        }
    }

    pub(super) fn loading_head(&self) -> bool {
        matches!(self.head, Some(HeadRequest::Loading { .. }))
    }

    pub(super) fn has_new_page(&self) -> bool {
        self.pending.is_some()
    }

    fn replace(&mut self, page: FeedPage, fetched_at: Instant, reset_scroll: bool) {
        self.baseline.clone_from(&page.update_baseline);
        self.newest = newest_post(&page.items);
        self.listing.posts.error = None;
        self.listing.receive(Ok(page), None);
        self.pending = None;
        self.refresh_error = None;
        self.fetched_at = Some(fetched_at);
        if reset_scroll {
            self.listing.viewport.reset();
        }
    }

    fn has_new_items(&self, items: &[FeedItem]) -> bool {
        let rows = &self.listing.posts.rows;
        items.iter().any(|item| match item {
            FeedItem::Post(post) => !rows.contains(post.id),
            FeedItem::Folded(label) => !rows
                .items
                .iter()
                .any(|row| matches!(row, FeedRow::Folded(existing) if existing == label)),
        })
    }

    fn load_failed(&mut self, error: RequestError) {
        if self.listing.posts.loaded {
            self.refresh_error = Some(error);
        } else {
            self.listing.posts.error = Some(PageError { error, append: false });
        }
    }

    fn stage(&mut self, page: Option<FeedPage>, fetched_at: Instant) {
        let newest = self.newest;
        self.pending = page
            .filter(|page| {
                newest_post(&page.items).is_some_and(|id| newest.is_none_or(|visible| id.0 > visible.0))
            })
            .map(|page| PendingPage { page, fetched_at });
    }

    fn apply_pending(&mut self) -> bool {
        if self.loading_head() {
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        self.head.take();
        self.replace(pending.page, pending.fetched_at, true);
        true
    }
}

fn newest_post(rows: &[FeedItem]) -> Option<DynamicId> {
    rows.iter()
        .filter_map(|item| match item {
            FeedItem::Post(post) => Some(post.id),
            FeedItem::Folded(_) => None,
        })
        .max_by_key(|id| id.0)
}

impl DynamicsView {
    pub(super) fn resume_feed(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.signed_in().map(super::Writer::uid) else {
            return;
        };
        let revision = Self::revision(cx);
        let Body::Feed(feed) = &mut self.body else {
            return;
        };
        feed.set_owner(Some(owner));
        if self.content_revision != revision {
            self.content_revision = revision;
            feed.invalidate();
        }
        match feed.active.on_entry(Instant::now()) {
            OnEntry::Keep => {}
            OnEntry::Load => self.load_feed_head(false, cx),
            OnEntry::Check => self.check_feed_head(cx),
        }
        self.open_followed(LoadMode::Open, cx);
    }

    pub(super) fn refresh_feed(&mut self, cx: &mut Context<Self>) {
        self.load_feed_head(true, cx);
        self.open_followed(LoadMode::Refresh, cx);
    }

    pub fn reselect_feed(&mut self, cx: &mut Context<Self>) {
        if self.composer.is_some() || self.panel.is_some() || self.signed_in().is_none() {
            return;
        }
        let Body::Feed(feed) = &self.body else { return };
        if feed.active.listing.viewport.state.scroll_px_offset_for_scrollbar().y < gpui_kit::Pixels::ZERO
        {
            feed.active.listing.viewport.state.scroll_to(Default::default());
            cx.notify();
        } else {
            self.refresh_feed(cx);
        }
    }

    fn load_feed_head(&mut self, reset_scroll: bool, cx: &mut Context<Self>) {
        let Some(owner) = self.signed_in().map(super::Writer::uid) else {
            return;
        };
        let api = self.api.clone();
        let cookie = self.cookie();
        let revision = Self::revision(cx);
        let Body::Feed(feed) = &mut self.body else {
            return;
        };
        feed.set_owner(Some(owner));
        if self.content_revision != revision {
            self.content_revision = revision;
            feed.invalidate();
        }
        let entry = &mut feed.active;
        if entry.loading_head() {
            return;
        }
        let source = entry.listing.source;
        entry.head.take();
        entry.listing.posts.request.take();
        entry.listing.posts.error = None;
        entry.refresh_error = None;
        entry.refreshed_unchanged = None;
        entry.checked_at = Some(Instant::now());
        let snapshot = snapshots::dynamic_feed(owner, source);
        let hydrate = !reset_scroll && !entry.listing.posts.loaded;
        let generation = api.snapshots().revision();
        entry.head = Some(HeadRequest::Loading {
            _task: cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn_read(Priority::Interactive, async move {
                        if hydrate && let Some(snapshot) = snapshot {
                            let (cached, refresh) =
                                LoadMode::Open.plan(|| snapshot.read(api.snapshots()));
                            if let Some(page) = cached {
                                return Ok((page, refresh));
                            }
                        }
                        let page = api.dynamic_feed().dynamic_feed(source, None, cookie.as_ref())?;
                        if let Some(snapshot) = snapshot {
                            snapshot.write_at(api.snapshots(), generation, &page);
                        }
                        Ok((page, false))
                    })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    let current_revision = Self::revision(cx);
                    let Body::Feed(feed) = &mut view.body else {
                        return;
                    };
                    if feed.owner != Some(owner) {
                        return;
                    }
                    let active = feed.active.listing.source == source;
                    let Some(entry) = feed.entry_mut(source) else {
                        return;
                    };
                    entry.head.take();
                    if current_revision == revision {
                        match result {
                            Ok((page, stale)) => {
                                if reset_scroll
                                    && entry.listing.posts.loaded
                                    && !entry.has_new_items(&page.items)
                                {
                                    entry.refreshed_unchanged = Some(Feedback::pulse(cx));
                                }
                                entry.replace(page, Instant::now(), reset_scroll);
                                if stale {
                                    entry.fetched_at = Instant::now().checked_sub(FRESH_FOR);
                                    entry.checked_at = None;
                                }
                                if active {
                                    view.expanded.clear();
                                    view.comments = None;
                                    if stale {
                                        view.check_feed_head(cx);
                                    }
                                }
                            }
                            Err(error) => entry.load_failed(error),
                        }
                    }
                    cx.notify();
                });
            }),
        });
        cx.notify();
    }

    fn check_feed_head(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let cookie = self.cookie();
        let revision = Self::revision(cx);
        let local = ui_core::services::local_data(cx);
        let Body::Feed(feed) = &mut self.body else {
            return;
        };
        let owner = feed.owner;
        let generation = api.snapshots().revision();
        let entry = &mut feed.active;
        let source = entry.listing.source;
        let baseline = entry.baseline.clone();
        entry.checked_at = Some(Instant::now());
        entry.head = Some(HeadRequest::Checking {
            _task: cx.spawn(async move |view, cx| {
                let executor = cx.background_executor().clone();
                let updates = if let Some(baseline) = baseline {
                    let api = api.clone();
                    let cookie = cookie.clone();
                    executor
                        .spawn_read(Priority::Background, async move {
                            api.dynamic_feed().has_dynamic_feed_updates(
                                source,
                                &baseline,
                                cookie.as_ref(),
                            )
                        })
                        .await
                } else {
                    Ok(None)
                };
                let result = match updates {
                    Ok(Some(false)) => Ok(None),
                    Ok(_) => {
                        executor
                            .spawn_read(Priority::Background, async move {
                                let page =
                                    api.dynamic_feed().dynamic_feed(source, None, cookie.as_ref())?;
                                if let Some(snapshot) =
                                    owner.and_then(|uid| snapshots::dynamic_feed(uid, source))
                                {
                                    snapshot.write_at(api.snapshots(), generation, &page);
                                }
                                Ok(Some(page))
                            })
                            .await
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = &result {
                    let reason = error.to_string();
                    executor
                        .spawn(async move {
                            local.record_error("后台检查新动态失败", &reason);
                        })
                        .detach();
                }
                let _ = view.update(cx, |view, cx| {
                    let current_revision = Self::revision(cx);
                    let Body::Feed(feed) = &mut view.body else {
                        return;
                    };
                    if feed.owner != owner {
                        return;
                    }
                    let Some(entry) = feed.entry_mut(source) else {
                        return;
                    };
                    entry.head.take();
                    if current_revision == revision
                        && let Ok(page) = result
                    {
                        entry.stage(page, Instant::now());
                    }
                    cx.notify();
                });
            }),
        });
    }

    pub(super) fn accept_new_feed(&mut self, cx: &mut Context<Self>) {
        if self.content_revision != Self::revision(cx)
            || self.account_revision
                != super::AccountChanges::revision(cx, app_core::accounts::Purpose::Main)
        {
            self.activate(cx);
            return;
        }
        let Body::Feed(feed) = &mut self.body else {
            return;
        };
        if feed.active.apply_pending() {
            self.expanded.clear();
            self.comments = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use app_core::{
        comments::Picture,
        dynamics::{Person, Post, Segment},
    };
    use gpui_kit::{ListOffset, px};

    use super::super::{FeedRows, PREPARED_POST_LIMIT};
    use super::*;

    #[test]
    fn reselecting_dynamic_tabs_scrolls_without_replacing_the_feed() {
        let offset = ListOffset { item_ix: 1, offset_in_item: px(36.) };
        for tab in [
            FeedTab::All,
            FeedTab::Video,
            FeedTab::TextAndImage,
            FeedTab::Forward,
            FeedTab::Pgc,
        ] {
            let mut feed = Feed::new(tab, None);
            let other = if tab == FeedTab::All {
                FeedTab::Video
            } else {
                FeedTab::All
            };
            feed.active.replace(page(10, "cursor"), Instant::now(), false);
            feed.active.listing.viewport.state.scroll_to(offset);
            assert!(!feed.scroll_reselected_feed(tab, 1));
            assert!(!feed.scroll_reselected_feed(other, 2));
            assert_eq!(feed.active.listing.viewport.state.logical_scroll_top(), offset);
            assert!(feed.scroll_reselected_feed(tab, 2));
            assert_eq!(feed.active.listing.viewport.state.logical_scroll_top(), Default::default());
            assert_eq!(feed.active.listing.posts.next.as_deref(), Some("cursor"));
        }
    }

    #[test]
    fn followed_rail_is_visible_only_on_the_signed_in_all_tab() {
        let mut feed = Feed::new(FeedTab::All, None);
        assert!(!feed.shows_followed());

        feed.set_owner(Some(NonZeroU64::MIN));
        assert!(feed.shows_followed());
        for tab in [FeedTab::Video, FeedTab::TextAndImage, FeedTab::Forward, FeedTab::Pgc] {
            assert!(feed.select_tab(tab));
            assert!(!feed.shows_followed());
            assert_eq!(feed.active.listing.source, tab.source());

            assert!(feed.select_tab(FeedTab::All));
            assert!(feed.shows_followed());
            assert_eq!(feed.active.listing.source, Source::All);
        }
    }

    #[test]
    fn followed_snapshot_is_account_scoped_and_unchanged_head_keeps_appended_authors() {
        use ui_core::snapshot::fixtures::Snapshots;

        let uid = NonZeroU64::MIN;
        let first = Page {
            items: vec![followed_author(3)],
            next: Some("next".into()),
        };
        let fresh = Snapshots::default();
        snapshots::followed_authors(uid).write(&fresh, &first);
        let mut feed = Feed::new(FeedTab::All, Some(uid));
        assert_eq!(feed.begin_followed(LoadMode::Open, &fresh), (true, false));
        assert_eq!(feed.followed.rows, first.items);
        assert_eq!(feed.followed.next, first.next);
        assert_eq!(feed.begin_followed(LoadMode::Refresh, &fresh), (false, true));

        let stale = Snapshots::stale();
        snapshots::followed_authors(uid).write(&stale, &first);
        let mut feed = Feed::new(FeedTab::All, Some(uid));
        assert_eq!(feed.begin_followed(LoadMode::Open, &stale), (true, true));
        assert!(feed.select_followed_author(Some(first.items[0].person.id)));
        feed.receive_followed(Ok(Page { items: vec![followed_author(4)], next: None }), Some("next"));
        assert!(!feed.replace_followed_head(first));
        assert_eq!(feed.followed.rows.len(), 2);
        assert!(!feed.followed.rows[0].has_update);
        assert!(feed.followed.next.is_none());

        feed.set_owner(NonZeroU64::new(2));
        assert_eq!(feed.begin_followed(LoadMode::Open, &stale), (false, true));
        assert!(feed.followed.rows.is_empty());
        feed.set_owner(None);
        assert_eq!(feed.begin_followed(LoadMode::Open, &stale), (false, false));
    }

    #[test]
    fn followed_author_filter_keeps_the_all_tab_and_both_all_controls_reset_it() {
        let mut feed = Feed::new(FeedTab::All, Some(NonZeroU64::MIN));
        assert!(feed.shows_followed());
        let first = followed_author(1);
        let other = followed_author(2);
        let id = first.person.id;
        feed.active.replace(page(10, "all"), Instant::now(), false);
        feed.receive_followed(
            Ok(Page {
                items: vec![first.clone(), other.clone()],
                next: Some("more".into()),
            }),
            None,
        );

        assert!(feed.select_followed_author(Some(id)));
        assert!(feed.shows_followed());
        assert_eq!(feed.tab, FeedTab::All);
        assert_eq!(feed.active.listing.source, Source::Followed(id));
        assert!(!feed.scroll_reselected_feed(FeedTab::All, 2));
        assert!(!feed.followed.rows[0].has_update);
        assert!(feed.followed.rows[1].has_update);

        let appended = followed_author(3);
        feed.receive_followed(
            Ok(Page {
                items: vec![first.clone(), appended.clone()],
                next: None,
            }),
            Some("more"),
        );
        assert_eq!(
            feed.followed.rows,
            [FollowedAuthor { has_update: false, ..first }, other, appended]
        );
        assert_eq!(feed.followed.next, None);

        assert!(!feed.select_followed_author(Some(id)));
        assert!(feed.select_tab(FeedTab::All));
        assert!(feed.shows_followed());
        assert_eq!(feed.active.listing.source, Source::All);
        assert_eq!(feed.active.listing.posts.next.as_deref(), Some("all"));

        assert!(feed.select_followed_author(Some(id)));
        assert!(feed.select_followed_author(None));
        assert!(feed.shows_followed());
        assert_eq!(feed.active.listing.source, Source::All);
    }

    fn followed_author(id: u64) -> FollowedAuthor {
        FollowedAuthor {
            person: Person {
                id: NonZeroU64::new(id).unwrap(),
                name: id.to_string(),
                avatar: None,
            },
            has_update: true,
        }
    }

    fn post(id: u64) -> Post {
        Post {
            id: DynamicId(NonZeroU64::new(id).unwrap()),
            author: None,
            published: String::new(),
            published_action: None,
            title: String::new(),
            body: Vec::new(),
            caption: None,
            commercial: false,
            pictures: Vec::new(),
            topic: None,
            original: None,
            media: None,
            stats: Default::default(),
            pinned: false,
            private: false,
            vote: None,
            vote_title: None,
            reservation: None,
            comment_subject: None,
            folded: None,
            folded_ids: Vec::new(),
            full_text_in_opus: false,
            comments_closed: false,
            comments_selected: false,
        }
    }

    fn item(post: Post) -> FeedItem {
        FeedItem::Post(Box::new(post))
    }

    fn page(id: u64, cursor: &str) -> FeedPage {
        FeedPage {
            items: vec![item(post(id))],
            next: Some(cursor.into()),
            sorts: Vec::new(),
            default_sort: None,
            update_baseline: Some(id.to_string()),
        }
    }

    #[test]
    fn offline_feed_keeps_the_cursor_and_visible_post_after_a_failed_refresh() {
        let store = ui_core::snapshot::fixtures::Snapshots::stale();
        let uid = NonZeroU64::MIN;
        let snapshot = snapshots::dynamic_feed(uid, Source::All).unwrap();
        snapshot.write(&store, &page(23, "next"));
        let (cached, refresh) = LoadMode::Open.plan(|| snapshot.read(&store));
        assert!(refresh);
        let mut entry = FeedEntry::new(Source::All);
        entry.replace(cached.unwrap(), Instant::now(), false);
        entry.load_failed(RequestError::Retryable("offline".into()));
        assert_eq!(entry.listing.posts.next.as_deref(), Some("next"));
        assert_eq!(entry.newest, Some(DynamicId(NonZeroU64::new(23).unwrap())));
        assert!(
            snapshots::dynamic_feed(uid, Source::Video)
                .unwrap()
                .read(&store)
                .into_value()
                .is_none()
        );
        assert!(
            snapshots::dynamic_feed(NonZeroU64::new(2).unwrap(), Source::All)
                .unwrap()
                .read(&store)
                .into_value()
                .is_none()
        );
    }

    #[test]
    fn session_finds_the_same_dynamic_after_new_posts_shift_its_row() {
        let mut entry = FeedEntry::new(Source::All);
        let id = DynamicId(NonZeroU64::new(22).unwrap());
        entry.listing.viewport.resume = Some((id, 17.5));
        entry.listing.sync(|_| true);
        let mut posts = page(23, "next");
        posts.items.push(item(post(22)));
        entry.replace(posts, Instant::now(), false);
        entry.listing.sync(|_| true);
        assert_eq!(entry.listing.viewport.anchor(), Some((id, 17.5)));
    }

    #[test]
    fn filtered_tabs_pause_empty_pagination_and_keep_independent_cursors() {
        let mut feed = Feed::new(FeedTab::Forward, Some(NonZeroU64::MIN));
        let listing = &mut feed.active.listing;
        for n in 0..Listing::EMPTY_PAGE_LIMIT {
            let mut empty = page(1, &(n + 1).to_string());
            empty.items.clear();
            let previous = n.to_string();
            assert!(!listing.pagination_paused());
            listing.receive(Ok(empty), (n > 0).then_some(previous.as_str()));
        }
        assert!(listing.pagination_paused());
        let cursor = listing.posts.next.clone();
        assert!(feed.select_tab(FeedTab::TextAndImage));
        feed.active.replace(page(12, "image"), Instant::now(), false);
        assert!(!feed.active.listing.pagination_paused());
        assert!(feed.select_tab(FeedTab::Forward));
        let listing = &mut feed.active.listing;
        assert_eq!(listing.posts.next, cursor);
        assert!(listing.pagination_paused());
        listing.receive(Ok(page(7, "forward")), cursor.as_deref());
        assert!(!listing.pagination_paused());
        assert_eq!(listing.posts.rows.len(), 1);
        assert!(feed.select_tab(FeedTab::TextAndImage));
        assert_eq!(feed.active.listing.posts.next.as_deref(), Some("image"));
    }

    #[test]
    fn reopening_checks_only_after_the_freshness_window() {
        let mut entry = FeedEntry::new(Source::All);
        let now = Instant::now();
        assert_eq!(entry.on_entry(now), OnEntry::Load);
        entry.replace(page(10, "next"), now, false);
        assert_eq!(entry.on_entry(now + Duration::from_secs(179)), OnEntry::Keep);
        let expired = now + Duration::from_secs(180);
        assert_eq!(entry.on_entry(expired), OnEntry::Check);

        entry.checked_at = Some(expired);
        assert_eq!(entry.on_entry(expired + Duration::from_secs(1)), OnEntry::Keep);
        assert_eq!(entry.on_entry(expired + Duration::from_secs(180)), OnEntry::Check);
    }

    #[test]
    fn new_page_replaces_the_visible_list_only_after_accepting_it() {
        let mut entry = FeedEntry::new(Source::All);
        let now = Instant::now();
        entry.replace(page(10, "old"), now, false);
        let offset = ListOffset { item_ix: 1, offset_in_item: px(480.) };
        entry.listing.viewport.state.scroll_to(offset);
        entry.stage(Some(page(9, "older")), now);
        assert!(!entry.has_new_page());

        entry.stage(Some(page(20, "new")), now);
        assert!(entry.has_new_page());
        assert_eq!(entry.listing.posts.next.as_deref(), Some("old"));
        assert_eq!(entry.listing.viewport.state.logical_scroll_top(), offset);

        assert!(entry.apply_pending());
        assert_eq!(entry.listing.posts.next.as_deref(), Some("new"));
        assert_eq!(entry.baseline.as_deref(), Some("20"));
        assert_eq!(entry.listing.viewport.state.logical_scroll_top(), Default::default());
        assert!(!entry.has_new_page());
    }

    #[test]
    fn a_failed_refresh_keeps_the_cached_list_and_scroll_position() {
        let mut entry = FeedEntry::new(Source::Video);
        let now = Instant::now();
        entry.replace(page(10, "old"), now, false);
        let offset = ListOffset { item_ix: 1, offset_in_item: px(240.) };
        entry.listing.viewport.state.scroll_to(offset);
        entry.load_failed(RequestError::Retryable("offline".into()));

        assert!(entry.refresh_error.as_ref().unwrap().can_retry());
        assert_eq!(entry.listing.posts.next.as_deref(), Some("old"));
        assert_eq!(entry.listing.viewport.state.logical_scroll_top(), offset);
        entry.replace(page(20, "new"), now, true);
        assert!(entry.refresh_error.is_none());
        assert_eq!(entry.listing.posts.next.as_deref(), Some("new"));
        assert_eq!(entry.listing.viewport.state.logical_scroll_top(), Default::default());
    }

    #[test]
    fn lru_keeps_all_dynamics_and_restores_each_retained_filter() {
        let mut feed = Feed::new(FeedTab::All, Some(NonZeroU64::MIN));
        let now = Instant::now();
        feed.active.replace(page(10, "all"), now, false);
        let offset = ListOffset { item_ix: 1, offset_in_item: px(260.) };
        feed.active.listing.viewport.state.scroll_to(offset);
        for id in 2..=10 {
            feed.select(Source::Followed(NonZeroU64::new(id).unwrap()));
            feed.active.replace(page(id, "followed"), now, false);
        }
        assert!(feed.entry_mut(Source::Followed(NonZeroU64::new(2).unwrap())).is_none());
        assert!(feed.select(Source::All));
        assert_eq!(feed.active.listing.posts.next.as_deref(), Some("all"));
        assert_eq!(feed.active.listing.viewport.state.logical_scroll_top(), offset);
        assert!(feed.select(Source::Followed(NonZeroU64::new(10).unwrap())));
        assert_eq!(feed.active.listing.posts.next.as_deref(), Some("followed"));
    }

    #[test]
    fn account_switch_discards_pending_and_inactive_feeds() {
        let original = Some(NonZeroU64::MIN);
        let mut feed = Feed::new(FeedTab::All, original);
        let now = Instant::now();
        feed.active.replace(page(10, "all"), now, false);
        feed.select(Source::Video);
        feed.active.replace(page(20, "video"), now, false);
        feed.active.stage(Some(page(30, "pending")), now);

        feed.set_owner(original);
        assert!(feed.active.has_new_page());

        feed.set_owner(NonZeroU64::new(2));
        assert_eq!(feed.active.listing.source, Source::All);
        assert_eq!(feed.active.on_entry(now), OnEntry::Load);
        assert_eq!(feed.active.listing.posts.rows.len(), 0);
        assert!(!feed.active.has_new_page());
        assert!(feed.entry_mut(Source::Video).is_none());
        feed.active.replace(page(20, "new account"), now, false);
        feed.set_owner(None);
        assert_eq!(feed.active.listing.posts.rows.len(), 0);
    }

    #[test]
    fn switching_accounts_resets_the_followed_rail_and_author_filter() {
        let original = Some(NonZeroU64::MIN);
        let mut feed = Feed::new(FeedTab::All, original);
        let author = followed_author(42);
        let id = author.person.id;
        feed.receive_followed(Ok(Page { items: vec![author], next: Some("more".into()) }), None);
        assert!(feed.select_followed_author(Some(id)));
        feed.followed.request = Some(Task::ready(()));

        feed.set_owner(original);
        assert_eq!(feed.active.listing.source, Source::Followed(id));
        assert!(feed.followed.request.is_some());

        feed.set_owner(NonZeroU64::new(2));
        assert!(feed.shows_followed());
        assert_eq!(feed.active.listing.source, Source::All);
        assert!(feed.followed.rows.is_empty());
        assert!(!feed.followed.loaded);
        assert!(feed.followed.request.is_none());
        assert!(feed.followed.next.is_none());
    }

    #[test]
    fn appending_history_does_not_turn_an_unchanged_head_into_new_items() {
        let mut entry = FeedEntry::new(Source::All);
        let now = Instant::now();
        entry.replace(page(30, "head"), now, false);
        entry.listing.receive(Ok(page(10, "older")), Some("head"));
        entry.stage(Some(page(30, "same")), now);
        assert!(!entry.has_new_page());
        entry.stage(Some(page(31, "new")), now);
        assert!(entry.has_new_page());
    }

    #[test]
    fn a_short_filtered_feed_can_keep_paginating_and_show_older_posts_after_refiltering() {
        let mut listing = Listing::new(Source::All);
        let late = post(605).id;
        let visible = |post: &Post| post.id.0 == NonZeroU64::MIN || post.id == late;
        listing.receive(Ok(page(1, "next")), None);
        listing.sync(visible);

        let mut older = page(2, "more");
        older.items.extend((3..=640).map(|id| item(post(id))));
        listing.receive(Ok(older), Some("next"));
        assert_eq!(listing.posts.next.as_deref(), Some("more"));
        listing.sync(visible);

        listing.receive(Ok(page(2, "again")), Some("more"));
        listing.sync(|_| panic!("duplicate pages add no new posts to project"));
        assert_eq!(listing.viewport.len(), 2);
        assert!(matches!(
            listing.viewport.position(2).and_then(|pos| listing.posts.rows.get(pos)),
            Some(FeedRow::Post(post)) if post.id == late
        ));

        listing.viewport.invalidate();
        listing.sync(|_| true);
        assert_eq!(listing.viewport.len(), 640);
        assert!(matches!(
            listing.viewport.position(2).and_then(|pos| listing.posts.rows.get(pos)),
            Some(FeedRow::Post(post)) if post.id.0.get() == 2
        ));
    }

    #[test]
    fn pages_keep_first_posts_and_every_folded_row_in_input_order() {
        let mut listing = Listing::new(Source::All);
        let mut head = page(10, "older");
        head.items.push(FeedItem::Folded("folded".into()));
        listing.receive(Ok(head), None);
        listing.sync(|_| true);

        let mut duplicate = post(10);
        duplicate.title = "duplicate from another page".into();
        let mut same_page = post(11);
        same_page.title = "duplicate from this page".into();
        let mut tail = page(10, "more");
        tail.items = vec![
            item(duplicate),
            FeedItem::Folded("folded".into()),
            item(post(11)),
            item(same_page),
            FeedItem::Folded("folded".into()),
            item(post(12)),
        ];
        listing.receive(Ok(tail), Some("older"));
        let filtered = std::cell::Cell::new(0);
        listing.sync(|_| {
            filtered.set(filtered.get() + 1);
            true
        });
        assert_eq!(filtered.get(), 2);
        assert_eq!(listing.viewport.len(), 6);
        let order: Vec<_> = (1..=listing.viewport.len())
            .map(|index| {
                let raw = listing.viewport.position(index).unwrap();
                match listing.posts.rows.get(raw).unwrap() {
                    FeedRow::Post(post) => {
                        assert!(post.title.is_empty());
                        Some(post.id.0.get())
                    }
                    FeedRow::Folded(label) => {
                        assert_eq!(label, "folded");
                        None
                    }
                }
            })
            .collect();
        assert_eq!(order, [Some(10), None, None, Some(11), None, Some(12)]);
    }

    #[test]
    fn scrolling_back_after_loading_older_posts_keeps_the_first_page_in_order() {
        let mut listing = Listing::new(Source::All);
        let mut head = page(1, "second");
        head.items.extend((2..=600).map(|id| item(post(id))));
        listing.receive(Ok(head), None);
        listing.sync(|_| true);
        let near_tail = ListOffset { item_ix: 580, offset_in_item: px(14.) };
        listing.viewport.state.scroll_to(near_tail);

        let mut older = page(601, "third");
        older.items.extend((602..=660).map(|id| item(post(id))));
        listing.receive(Ok(older), Some("second"));
        listing.sync(|_| true);
        let offset_after_append = listing.viewport.state.logical_scroll_top();
        listing.viewport.state.scroll_to(ListOffset {
            item_ix: listing.viewport.len(),
            offset_in_item: px(8.),
        });

        let mut duplicate = post(1);
        duplicate.title = "duplicate from an older page".into();
        let mut last_page = page(661, "end");
        last_page.items.push(item(duplicate));
        listing.receive(Ok(last_page), Some("third"));
        listing.sync(|_| true);

        listing
            .viewport
            .state
            .scroll_to(ListOffset { item_ix: 1, offset_in_item: px(0.) });
        let first = listing.viewport.state.logical_scroll_top().item_ix;
        let post_id_at = |index| match listing
            .viewport
            .position(index)
            .and_then(|position| listing.posts.rows.get(position))
        {
            Some(FeedRow::Post(post)) => {
                assert!(post.title.is_empty());
                post.id.0.get()
            }
            _ => panic!("expected a post at row {index}"),
        };
        assert_eq!([post_id_at(first), post_id_at(first + 1), post_id_at(first + 2)], [1, 2, 3]);
        assert_eq!(offset_after_append, near_tail);
        assert_eq!(listing.viewport.len(), 661);
        assert_eq!(post_id_at(661), 661);
    }

    #[test]
    fn head_replaces_rows_and_the_index_only_on_success() {
        let mut listing = Listing::new(Source::All);
        let mut head = page(1, "older");
        head.items.push(item(post(2)));
        listing.receive(Ok(head), None);
        listing.sync(|_| true);

        let first = post(1).id;
        listing.receive(Err(RequestError::Retryable("offline".into())), None);
        assert!(listing.posts.rows.contains(first));
        assert_eq!(listing.viewport.len(), 2);

        let mut head = page(1, "new");
        let FeedItem::Post(post) = &mut head.items[0] else {
            unreachable!();
        };
        post.stats.likes = 5;
        listing.receive(Ok(head), None);
        listing.sync(|_| true);
        assert_eq!(listing.viewport.len(), 1);
        assert_eq!(listing.posts.rows.post_mut(first).unwrap().stats.likes, 5);
        assert_eq!(listing.posts.rows.len(), 1);
    }

    #[test]
    fn prepared_card_cache_releases_body_and_pictures_without_releasing_the_post() {
        let mut rows = FeedRows::default();
        let mut first = post(1);
        first.body.push(Segment::Text("original body".into()));
        first.pictures.push(Picture {
            url: "http://localhost/first.png".into(),
            width: 160,
            height: 90,
            motion: None,
        });
        rows.extend(
            std::iter::once(item(first))
                .chain((2..=PREPARED_POST_LIMIT as u64 + 1).map(|id| item(post(id))))
                .collect(),
        );
        let mut bodies = Vec::new();
        let mut pictures = Vec::new();
        for position in 0..rows.len() {
            rows.prepare(position);
            let Some(FeedRow::Post(post)) = rows.get(position) else {
                panic!("expected a post");
            };
            let content = post.content();
            bodies.push(Rc::downgrade(content.body()));
            pictures.push(Arc::downgrade(content.pictures()));
        }
        assert!(bodies[0].upgrade().is_none());
        assert!(pictures[0].upgrade().is_none());
        assert_eq!(
            bodies.iter().filter(|body| body.upgrade().is_some()).count(),
            PREPARED_POST_LIMIT
        );
        assert_eq!(
            pictures.iter().filter(|pictures| pictures.upgrade().is_some()).count(),
            PREPARED_POST_LIMIT
        );

        rows.prepare(2);
        let Some(FeedRow::Post(cached)) = rows.get(2) else {
            panic!("expected a cached post");
        };
        assert!(Rc::ptr_eq(&bodies[2].upgrade().unwrap(), cached.content().body()));
        assert!(Arc::ptr_eq(&pictures[2].upgrade().unwrap(), cached.content().pictures()));

        rows.prepare(0);
        assert!(bodies[1].upgrade().is_none());
        assert!(pictures[1].upgrade().is_none());
        let Some(FeedRow::Post(first)) = rows.get(0) else {
            panic!("expected to recover the first post");
        };
        let content = first.content();
        assert_eq!(content.body().text.as_ref(), "original body");
        assert_eq!(content.pictures()[0].url, "http://localhost/first.png");
    }

    #[test]
    fn updating_stats_preserves_active_and_cached_projection_and_scroll() {
        let mut feed = Feed::new(FeedTab::All, Some(NonZeroU64::MIN));
        let now = Instant::now();
        let offset = ListOffset { item_ix: 1, offset_in_item: px(27.) };
        for source in [Source::All, Source::Video] {
            feed.select(source);
            let mut page = page(10, "next");
            page.items.push(item(post(11)));
            feed.active.replace(page, now, false);
            feed.active.listing.sync(|_| true);
            feed.active.listing.viewport.state.scroll_to(offset);
        }

        let mut body = Body::Feed(Box::new(feed));
        let id = post(10).id;
        body.update_post(id, |post| {
            let stats = post.stats_mut();
            stats.liked = true;
            stats.likes += 1;
            stats.comments += 2;
        });
        body.for_each_listing(|listing| {
            listing.sync(|_| panic!("stats do not change visibility"));
            assert_eq!(listing.viewport.state.logical_scroll_top(), offset);
            let rows = &mut listing.posts.rows;
            let updated = rows.post_mut(id).unwrap();
            assert_eq!(
                (updated.stats.liked, updated.stats.likes, updated.stats.comments),
                (true, 1, 2)
            );
            assert_eq!(rows.post_mut(post(11).id).unwrap().stats, Default::default());
        });

        let mut detail = Body::Post(
            super::super::DetailTarget::Dynamic(id),
            super::super::Load::Ready(post(10).into()),
            Default::default(),
        );
        detail.update_post(post(11).id, |_| panic!("other posts do not affect this detail"));
        detail.update_post(id, |post| post.stats_mut().comments += 1);
        assert!(
            matches!(detail, Body::Post(_, super::super::Load::Ready(post), _) if post.stats.comments == 1)
        );
    }

    #[test]
    fn platform_blocks_apply_to_quoted_authors_independently_of_local_blocks() {
        use super::super::{BlockedAuthors, allows_post};
        let mut original = post(20);
        let id = NonZeroU64::MIN;
        original.author = Some(app_core::dynamics::Person { id, name: "UP".into(), avatar: None });
        let mut reshare = post(11);
        reshare.original = Some(Box::new(original));
        let mut blocked = BlockedAuthors {
            platform: ui_core::feed::PlatformBlocks(std::collections::HashSet::from([id]).into()),
            ..Default::default()
        };
        let prefs = Default::default();
        assert!(!allows_post(&prefs, &blocked, &reshare));
        blocked.platform = Default::default();
        assert!(allows_post(&prefs, &blocked, &reshare));
        blocked.local.insert(id);
        assert!(!allows_post(&prefs, &blocked, &reshare));
    }

    #[test]
    fn hiding_attachments_keeps_posts_and_reposts_until_whole_post_blocking_is_enabled() {
        use app_core::dynamics::{AttachmentKind, Media, MediaKind};
        use super::super::{DynamicsPrefs, allows_post};

        let mut original = post(20);
        original.commercial = true;
        original.media = Some(Media {
            label: "商品".into(),
            target: None,
            cover: None,
            owner: None,
            kind: MediaKind::Attachment(AttachmentKind::Product),
        });
        let mut reshare = post(11);
        reshare.original = Some(Box::new(original));
        let quoted = reshare.original.as_deref().unwrap();
        let blocked = Default::default();
        let mut prefs = DynamicsPrefs::default();
        prefs.filters.hidden_cards.insert(AttachmentKind::Game);
        assert!(prefs.filters.visible_media(quoted).is_some());
        prefs.filters.hidden_cards.insert(AttachmentKind::Product);
        assert!(prefs.filters.visible_media(quoted).is_none());
        assert!(allows_post(&prefs, &blocked, quoted));
        assert!(allows_post(&prefs, &blocked, &reshare));
        prefs.filters.hide_commercial = true;
        assert!(!allows_post(&prefs, &blocked, quoted));
        assert!(!allows_post(&prefs, &blocked, &reshare));
        prefs.filters.hidden_cards.clear();
        assert!(prefs.filters.visible_media(quoted).is_some());
        assert!(!allows_post(&prefs, &blocked, &reshare));
    }

    #[test]
    fn changing_filters_rechecks_quoted_content_but_keeps_folded_rows() {
        let mut listing = Listing::new(Source::All);
        let mut quoted = post(20);
        quoted.title = "Keyword in a quote".into();
        let mut reshare = post(11);
        reshare.original = Some(Box::new(quoted));
        let mut head = page(10, "next");
        head.items.push(item(reshare));
        head.items.push(FeedItem::Folded("folded".into()));
        listing.receive(Ok(head), None);
        listing.sync(|_| true);
        assert_eq!(listing.viewport.len(), 3);

        let prefs = super::super::DynamicsPrefs {
            keywords: vec!["keyword".into()],
            ..Default::default()
        };
        listing.viewport.invalidate();
        listing.sync(|post| super::super::allows_post(&prefs, &Default::default(), post));
        assert_eq!(listing.viewport.len(), 2);
        assert!(matches!(
            listing.viewport.position(2).and_then(|pos| listing.posts.rows.get(pos)),
            Some(FeedRow::Folded(label)) if label == "folded"
        ));
    }
}
