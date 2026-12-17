use ui_core::network::{Priority, ReadExecutor};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    rc::Rc,
};

use app_core::{
    RequestError,
    comments::{Comment, Replies, ReplyWindow, Sort},
};
use gpui_kit::{Context, ListAlignment, ListOffset, ListState, Pixels, px};

use super::{CommentsView, Id, Panel, ReturnToComments};
use ui_core::snapshot::Load;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Request {
    Page(NonZeroU32),
    Seek(usize),
}

impl Request {
    fn page(self) -> Option<NonZeroU32> {
        match self {
            Self::Page(page) => Some(page),
            Self::Seek(index) => ReplyWindow::page_at(index),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DisplayRow {
    pub id: Id,
    pub index: usize,
    pub depth: usize,
    pub branch: bool,
}

struct Layout {
    rows: Rc<[DisplayRow]>,
    selected: Option<Id>,
    dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ThreadMode {
    List,
    Tree,
    Context(Id),
}

pub(super) enum ThreadTarget {
    Link(Id),
    Posted(Box<Comment>),
}

enum Selection {
    Found(Id),
    Missing,
    None,
}

pub(super) struct Thread {
    pub root: Id,
    pub(super) return_to: Option<ReturnToComments>,
    pub data: Load<ReplyWindow>,
    pub sort: Sort,
    pub mode: ThreadMode,
    pub open_branches: HashSet<Id>,
    pub(super) page_error: Option<(Request, RequestError)>,
    target: Option<ThreadTarget>,

    pub scroll: super::scroll::ReplyScroll,
    pub(super) list: ListState,
    layout: RefCell<Layout>,
    list_rem_size: Cell<Option<Pixels>>,
    pub(super) reveal: Cell<Option<Id>>,
    pub(super) open_reveal: Option<Rc<super::scroll::OpenReveal>>,
}

pub(super) struct Row<'a> {
    pub comment: &'a Comment,
    pub depth: usize,
    pub branch: bool,
}

impl Thread {
    pub fn new(root: Id, target: Option<ThreadTarget>) -> Self {
        Self {
            root,
            return_to: None,
            data: Load::Loading,
            sort: Sort::New,
            mode: ThreadMode::List,
            open_branches: HashSet::new(),
            page_error: None,
            target,

            scroll: Default::default(),
            list: ListState::new(0, ListAlignment::Top, px(320.)),
            layout: RefCell::new(Layout { rows: Rc::default(), dirty: true, selected: None }),
            list_rem_size: Cell::new(None),
            reveal: Cell::new(None),
            open_reveal: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.layout.get_mut().dirty = true;
    }

    pub fn time_list(&self) -> bool {
        self.sort == Sort::New && self.mode == ThreadMode::List && self.target.is_none()
    }

    pub(super) fn reset_order(&mut self) {
        self.invalidate();
        self.page_error = None;
        self.scroll = Default::default();
        if self.time_list()
            && let Load::Ready(data) = &mut self.data
        {
            data.limit_to_first_window();
        }
        self.layout.get_mut().rows = Rc::default();
        self.list.reset(0);
    }

    fn next_request(&self) -> Option<Request> {
        if let Some((retry, error)) = &self.page_error
            && matches!(self.data, Load::Ready(_))
        {
            return error.can_retry().then_some(*retry);
        }
        match &self.data {
            Load::Ready(data) => {
                if (self.sort == Sort::Hot || self.mode != ThreadMode::List)
                    && let Some(page) = data.previous()
                {
                    return Some(Request::Page(page));
                }
                data.replies.next.map(Request::Page)
            }
            _ => Some(Request::Page(NonZeroU32::MIN)),
        }
    }

    fn receive_page(
        &mut self,
        request: Request,
        page: NonZeroU32,
        replies: Replies,
    ) -> (Option<Request>, Selection) {
        self.invalidate();
        let retain_all = self.sort == Sort::Hot || self.mode != ThreadMode::List;
        if let Load::Ready(data) = &mut self.data
            && matches!(request, Request::Page(_))
        {
            data.extend(page, replies, retain_all);
        } else {
            self.data = Load::Ready(ReplyWindow::new(page, replies));
        }
        let Load::Ready(data) = &mut self.data else {
            unreachable!()
        };
        if let Request::Seek(index) = request {
            let offset = index
                .saturating_sub(data.start())
                .min(data.replies.items.len().saturating_sub(1));
            self.reveal.set(data.replies.items.get(offset).map(|row| row.id));
        }
        let selection = match self.target.take() {
            Some(ThreadTarget::Posted(row)) => {
                let id = row.id;
                data.insert_posted(*row);
                Selection::Found(id)
            }
            Some(ThreadTarget::Link(id)) if data.replies.root.id == id || data.contains(id) => {
                Selection::Found(id)
            }
            Some(ThreadTarget::Link(id)) if data.replies.next.is_some() => {
                self.target = Some(ThreadTarget::Link(id));
                Selection::None
            }
            Some(ThreadTarget::Link(_)) => Selection::Missing,
            None => Selection::None,
        };
        let next = if retain_all || self.target.is_some() {
            self.next_request()
        } else {
            None
        };
        (next, selection)
    }

    pub fn display_rows(&self, view: &CommentsView) -> Rc<[DisplayRow]> {
        let mut layout = self.layout.borrow_mut();
        if layout.dirty || layout.selected != view.selected {
            let Load::Ready(data) = &self.data else {
                return Rc::default();
            };
            let items = &data.replies.items;
            let rows: Rc<[DisplayRow]> = if self.time_list() {
                items
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| view.visible(row) || view.selected == Some(row.id))
                    .map(|(index, row)| DisplayRow { id: row.id, index, depth: 0, branch: false })
                    .collect()
            } else {
                let indices: HashMap<_, _> =
                    items.iter().enumerate().map(|(i, row)| (row.id, i)).collect();
                self.rows(usize::from(view.prefs.fold_depth), |row| {
                    view.visible(row) || view.selected == Some(row.id)
                })
                .into_iter()
                .map(|row| DisplayRow {
                    id: row.comment.id,
                    index: indices[&row.comment.id],
                    depth: row.depth,
                    branch: row.branch,
                })
                .collect()
            };
            self.replace_rows(&layout.rows, &rows);
            *layout = Layout { rows, dirty: false, selected: view.selected };
        }
        layout.rows.clone()
    }

    pub fn layout_rows(
        &self,
        view: &CommentsView,
        keyboard_reveal: Option<Id>,
        rem_size: Pixels,
    ) -> Rc<[DisplayRow]> {
        if self
            .list_rem_size
            .replace(Some(rem_size))
            .is_some_and(|previous| previous != rem_size)
        {
            self.list.remeasure();
        }
        let rows = self.display_rows(view);
        let selected = self.reveal.take().or(view.pending_reveal);
        if let Some(id) = selected.or(keyboard_reveal)
            && let Some(item_ix) = rows.iter().position(|row| row.id == id)
        {
            if selected.is_none() && self.list.bounds_for_item(item_ix).is_some() {
                self.list.scroll_to_reveal_item(item_ix);
            } else {
                self.list.scroll_to(ListOffset { item_ix, offset_in_item: px(0.) });
            }
        }
        rows
    }

    fn replace_rows(&self, old: &[DisplayRow], new: &[DisplayRow]) {
        let top = self.list.logical_scroll_top();
        let anchor = old.get(top.item_ix).map(|row| row.id);
        let same =
            |a: &DisplayRow, b: &DisplayRow| a.id == b.id && a.depth == b.depth && a.branch == b.branch;
        let old_start = new
            .first()
            .and_then(|first| old.iter().position(|row| same(row, first)))
            .unwrap_or(0);
        let new_start = old
            .first()
            .and_then(|first| new.iter().position(|row| same(row, first)))
            .unwrap_or(0);
        let shared = old[old_start..]
            .iter()
            .zip(&new[new_start..])
            .take_while(|(a, b)| same(a, b))
            .count();
        if shared == 0 {
            self.list.splice(0..old.len(), new.len());
        } else {
            if old_start + shared < old.len() || new_start + shared < new.len() {
                self.list
                    .splice(old_start + shared..old.len(), new.len() - new_start - shared);
            }
            if old_start != 0 || new_start != 0 {
                self.list.splice(0..old_start, new_start);
            }
        }
        if !(old_start..old_start + shared).contains(&top.item_ix)
            && let Some(id) = anchor
            && let Some(item_ix) = new.iter().position(|row| row.id == id)
        {
            self.list
                .scroll_to(ListOffset { item_ix, offset_in_item: top.offset_in_item });
        }
    }

    pub fn rows(&self, fold_depth: usize, visible: impl Fn(&Comment) -> bool) -> Vec<Row<'_>> {
        let Load::Ready(replies) = &self.data else {
            return Vec::new();
        };
        let replies = &replies.replies;
        let context = matches!(self.mode, ThreadMode::Context(_));
        let mut items: Vec<_> = replies.items.iter().filter(|row| context || visible(row)).collect();
        if self.sort == Sort::Hot {
            items.sort_by_key(|item| self.sort.reply_order(item));
        }
        match self.mode {
            ThreadMode::List => items
                .into_iter()
                .map(|comment| Row { comment, depth: 0, branch: false })
                .collect(),
            ThreadMode::Tree => self.tree_rows(items, fold_depth),
            ThreadMode::Context(id) => {
                let by_id: HashMap<_, _> = items.into_iter().map(|item| (item.id, item)).collect();
                let mut rows = Vec::new();
                let mut current = Some(id);
                let mut seen = HashSet::new();
                while let Some(id) = current.filter(|id| seen.insert(*id))
                    && let Some(&comment) = by_id.get(&id)
                {
                    if visible(comment) {
                        rows.push(Row { comment, depth: 1, branch: false });
                    }
                    current = comment.parent;
                }
                rows.reverse();
                rows
            }
        }
    }

    fn tree_rows<'a>(&self, ordered: Vec<&'a Comment>, fold_depth: usize) -> Vec<Row<'a>> {
        let ids: HashSet<_> = ordered.iter().map(|row| row.id).collect();
        let mut children: HashMap<Id, Vec<&Comment>> = HashMap::new();
        for &row in &ordered {
            let parent = row
                .parent
                .filter(|parent| *parent != row.id && ids.contains(parent))
                .unwrap_or(self.root);
            children.entry(parent).or_default().push(row);
        }

        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let roots = children.get(&self.root).into_iter().flatten().copied();
        for root in roots.chain(ordered.iter().copied()) {
            let mut stack = vec![(root, 1, true)];
            while let Some((comment, depth, visible)) = stack.pop() {
                if !seen.insert(comment.id) {
                    continue;
                }
                let kids = children
                    .get(&comment.id)
                    .filter(|items| items.iter().any(|child| !seen.contains(&child.id)));
                let branch = kids.is_some() && fold_depth != 0 && depth == fold_depth;
                if visible {
                    rows.push(Row { comment, depth, branch });
                }
                if let Some(kids) = kids {
                    let show_kids = visible && (!branch || self.open_branches.contains(&comment.id));
                    stack.extend(kids.iter().rev().map(|&kid| (kid, depth + 1, show_kids)));
                }
            }
        }
        rows
    }
}

impl CommentsView {
    pub(super) fn prefetch_replies(&mut self, root: Id, request: Request, cx: &mut Context<Self>) {
        if self.thread_request.is_some() || self.work.is_some() || self.sync_reader(cx) {
            return;
        }
        if let Some(thread) = self.inline_thread()
            && thread.root == root
            && thread.time_list()
            && thread.page_error.is_none()
            && let Load::Ready(data) = &thread.data
            && match request {
                Request::Page(page) => data.replies.next == Some(page) || data.previous() == Some(page),
                Request::Seek(index) => ReplyWindow::page_at(index).is_some(),
            }
        {
            self.request_replies(request, cx);
        }
    }

    pub(super) fn sort_thread(&mut self, sort: Sort, cx: &mut Context<Self>) {
        if let Panel::Thread(thread) = &mut self.panel
            && thread.sort != sort
        {
            self.thread_request.take();
            thread.sort = sort;
            thread.reset_order();
            if !thread.time_list() {
                self.load_thread(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn thread_mode(&mut self, mode: ThreadMode, cx: &mut Context<Self>) {
        if let Panel::Thread(thread) = &mut self.panel {
            thread.mode = mode;
            thread.reset_order();
            if let ThreadMode::Context(id) = mode {
                self.select(id);
            }
            if mode != ThreadMode::List {
                self.load_thread(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn load_thread(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.inline_thread().and_then(Thread::next_request) {
            self.request_replies(request, cx);
        }
    }

    fn request_replies(&mut self, mut request: Request, cx: &mut Context<Self>) {
        let Some(subject) = self.subject() else { return };
        let Panel::Thread(thread) = &mut self.panel else {
            return;
        };
        if !matches!(thread.data, Load::Ready(_)) {
            thread.data = Load::Loading;
        }

        if let Request::Seek(index) = request {
            thread.scroll.begin_seek(index);
        }
        let root = thread.root;
        thread.page_error = None;
        self.notice = None;
        let api = self.api.clone();
        let cookie = self.cookie();
        self.thread_request = Some(cx.spawn(async move |view, cx| {
            while let Some(page) = request.page() {
                let api = api.clone();
                let cookie = cookie.clone();
                let result = cx
                    .background_executor()
                    .spawn_read(Priority::Interactive, async move {
                        api.comments().replies(subject, root, page, cookie.as_ref())
                    })
                    .await;
                let next = view
                    .update(cx, |view, cx| {
                        let uid = view.uid();
                        let Panel::Thread(thread) = &mut view.panel else {
                            return None;
                        };
                        if matches!(request, Request::Seek(_)) {
                            thread.scroll.finish_seek();
                        }
                        let next = match result {
                            Ok(replies) => {
                                view.sent.index.observe(uid, &replies.root);
                                for row in &replies.items {
                                    view.sent.index.observe(uid, row);
                                }
                                let (next, selection) = thread.receive_page(request, page, replies);
                                match selection {
                                    Selection::Found(id) => view.select(id),
                                    Selection::Missing => {
                                        view.notice = Some("这条回复已不可见。".into());
                                    }
                                    Selection::None => {}
                                }
                                next
                            }
                            Err(error) => {
                                if matches!(thread.data, Load::Ready(_)) {
                                    thread.page_error = Some((request, error));
                                } else {
                                    thread.data = Load::Failed(error);
                                }
                                None
                            }
                        };
                        if next.is_none() {
                            view.thread_request.take();
                            cx.notify();
                        }
                        next
                    })
                    .ok()
                    .flatten();
                let Some(next) = next else { break };
                request = next;
            }
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: Id, root: Option<Id>) -> Comment {
        Comment {
            id,
            root,
            parent: root,
            author: Default::default(),
            message: "回复".into(),
            posted_at: 0,
            ip_location: None,
            likes: 0,
            vote: Default::default(),
            reply_count: 0,
            pictures: Vec::new(),
            emotes: Default::default(),
            mentions: Default::default(),
            links: Default::default(),
            folded: false,
            pin: None,
            author_liked: false,
            commercial: false,
        }
    }

    #[test]
    fn blocked_author_is_filtered_for_roots_and_replies() {
        let uid = Id::MIN;
        let prefs = Default::default();
        for root in [None, Some(uid)] {
            let mut comment = row(Id::new(2).unwrap(), root);
            comment.author.id = Some(uid);
            assert!(!crate::comment_visible(&comment, &prefs, None, |id| id == uid));
            assert!(crate::comment_visible(&comment, &prefs, None, |_| false));
        }
    }

    #[test]
    fn sent_reply_target_pages_until_the_reply_is_selected() {
        let root = row(Id::MIN, None);
        let reply = row(Id::new(3).unwrap(), Some(root.id));
        let mut sent = crate::sent::Sent::default();
        sent.index
            .record(app_core::links::CommentAnchor { id: reply.id, root: reply.root });
        assert!(sent.reply_target(root.id).is_none());
        sent.filter = crate::sent::Filter::Ready(vec![root.clone()]);
        let mut thread = Thread::new(root.id, sent.reply_target(root.id));
        let first = NonZeroU32::MIN;
        let second = NonZeroU32::new(2).unwrap();
        let (request, selection) = thread.receive_page(
            Request::Page(first),
            first,
            Replies {
                root: root.clone(),
                items: vec![row(Id::new(2).unwrap(), Some(root.id))],
                next: Some(second),
            },
        );
        assert!(matches!(selection, Selection::None));
        assert_eq!(request, Some(Request::Page(second)));
        let (request, selection) = thread.receive_page(
            request.unwrap(),
            second,
            Replies {
                root,
                items: vec![reply.clone()],
                next: NonZeroU32::new(3),
            },
        );
        assert!(matches!(selection, Selection::Found(id) if id == reply.id));
        assert!(request.is_none());
    }

    #[test]
    fn only_signed_in_readers_discover_their_own_replies() {
        let mut sent = app_core::history::SentComments::default();
        let root = Id::new(1).unwrap();
        let mut reply = row(Id::new(2).unwrap(), Some(root));
        sent.observe(None, &reply);
        reply.author.id = Id::new(3);
        sent.observe(Id::new(4), &reply);
        assert!(sent.is_empty());
        sent.observe(Id::new(3), &reply);
        assert_eq!(sent.roots(), [root]);
        sent.remove(root);
        assert!(sent.is_empty());
    }

    #[test]
    fn failed_seek_keeps_loaded_replies_and_retries_the_requested_page() {
        let root = row(Id::MIN, None);
        let mut thread = Thread::new(root.id, None);
        let page = NonZeroU32::MIN;
        let reply = row(Id::new(2).unwrap(), Some(root.id));
        thread.receive_page(
            Request::Page(page),
            page,
            Replies {
                root: root.clone(),
                items: vec![reply.clone()],
                next: NonZeroU32::new(2),
            },
        );
        let seek = Request::Seek(120);
        thread.page_error = Some((seek, RequestError::Unavailable("该评论已不可用".into())));
        assert_eq!(thread.next_request(), None);
        thread.page_error = Some((seek, RequestError::Retryable("加载失败".into())));
        assert_eq!(thread.next_request(), Some(seek));
        assert_eq!(thread.rows(0, |_| true)[0].comment.id, reply.id);
        thread.page_error = None;
        let page = seek.page().unwrap();
        let target = row(Id::new(122).unwrap(), Some(root.id));
        thread.receive_page(seek, page, Replies { root, items: vec![target.clone()], next: None });
        assert_eq!(thread.reveal.get(), Some(target.id));
        assert_eq!(thread.next_request(), None);
        let Load::Ready(data) = thread.data else {
            unreachable!()
        };
        assert_eq!(data.previous(), NonZeroU32::new(6));
        assert_eq!(data.replies.items, vec![target]);
    }

    #[test]
    fn time_paging_continues_beyond_two_pages_and_preserves_anchor() {
        let root = row(Id::MIN, None);
        let mut thread = Thread::new(root.id, None);
        let mut old = Vec::new();
        for n in 1..=5u32 {
            let page = NonZeroU32::new(n).unwrap();
            assert_eq!(thread.next_request(), Some(Request::Page(page)));
            let next = NonZeroU32::new(n + 1);
            let item = row(Id::new(u64::from(n) + 1).unwrap(), Some(root.id));
            let (scan, _) = thread.receive_page(
                Request::Page(page),
                page,
                Replies { root: root.clone(), items: vec![item], next },
            );
            assert!(scan.is_none());
            let new = thread
                .rows(0, |_| true)
                .into_iter()
                .enumerate()
                .map(|(index, r)| DisplayRow { id: r.comment.id, index, depth: 0, branch: false })
                .collect::<Vec<_>>();
            thread.replace_rows(&old, &new);
            let offset = ListOffset { item_ix: 0, offset_in_item: px(13.) };
            if n == 1 {
                thread.list.scroll_to(offset);
            }
            assert_eq!(thread.list.logical_scroll_top(), offset);
            old = new;
        }

        thread
            .list
            .scroll_to(ListOffset { item_ix: 1, offset_in_item: px(17.) });
        let mut new = old.clone();
        new.remove(0);
        thread.replace_rows(&old, &new);
        assert_eq!(
            thread.list.logical_scroll_top(),
            ListOffset { item_ix: 0, offset_in_item: px(17.) }
        );
    }

    #[test]
    fn posted_reply_stays_selected_when_the_server_page_is_stale() {
        let root = row(Id::MIN, None);
        let posted = row(Id::new(2).unwrap(), Some(root.id));
        let mut thread = Thread::new(root.id, Some(ThreadTarget::Posted(Box::new(posted.clone()))));

        let (_, selection) = thread.receive_page(
            Request::Page(NonZeroU32::MIN),
            NonZeroU32::MIN,
            Replies {
                root: root.clone(),
                items: Vec::new(),
                next: NonZeroU32::new(2),
            },
        );
        assert!(matches!(selection, Selection::Found(id) if id == posted.id));
        assert_eq!(thread.rows(0, |_| true)[0].comment, &posted);

        thread.receive_page(
            Request::Page(NonZeroU32::new(2).unwrap()),
            NonZeroU32::new(2).unwrap(),
            Replies { root, items: vec![posted], next: None },
        );
        assert_eq!(thread.rows(0, |_| true).len(), 1);
    }
}
