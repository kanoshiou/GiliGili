use std::{
    collections::{HashSet, VecDeque},
    mem,
    num::{NonZeroU32, NonZeroU64},
};

use super::{Comment, Replies};

pub const REPLY_PAGE_SIZE: u32 = 20;
pub(super) const WINDOW_PAGES: usize = 12;

struct ReplyPage {
    number: NonZeroU32,
    len: usize,
}

pub struct ReplyWindow {
    pub replies: Replies,
    earlier: VecDeque<ReplyPage>,
    last: ReplyPage,
    ids: HashSet<NonZeroU64>,
}

impl ReplyWindow {
    pub fn new(page: NonZeroU32, mut replies: Replies) -> Self {
        let mut ids = HashSet::new();
        Self::prepare(page, &mut replies, &mut ids);
        let last = ReplyPage { number: page, len: replies.items.len() };
        Self { replies, earlier: VecDeque::new(), last, ids }
    }

    fn prepare(page: NonZeroU32, replies: &mut Replies, ids: &mut HashSet<NonZeroU64>) {
        replies.next = replies.next.filter(|next| *next > page);
        replies
            .items
            .retain(|row| row.id != replies.root.id && ids.insert(row.id));
        replies.items.sort_unstable_by_key(|row| (row.posted_at, row.id));
    }

    fn first(&self) -> NonZeroU32 {
        self.earlier.front().unwrap_or(&self.last).number
    }

    pub fn previous(&self) -> Option<NonZeroU32> {
        NonZeroU32::new(self.first().get() - 1)
    }

    pub fn start(&self) -> usize {
        (self.first().get() as usize - 1).saturating_mul(REPLY_PAGE_SIZE as usize)
    }

    pub fn page_at(index: usize) -> Option<NonZeroU32> {
        NonZeroU32::new(u32::try_from(index / REPLY_PAGE_SIZE as usize).ok()?.checked_add(1)?)
    }

    pub fn contains(&self, id: NonZeroU64) -> bool {
        self.ids.contains(&id)
    }

    pub fn insert_posted(&mut self, row: Comment) {
        if self.ids.insert(row.id) {
            self.replies.items.push(row);
            self.last.len += 1;
        }
    }

    pub fn remove(&mut self, id: NonZeroU64) {
        if let Some(mut index) = self.replies.items.iter().position(|row| row.id == id) {
            self.replies.items.remove(index);
            self.ids.remove(&id);
            for page in self.earlier.iter_mut().chain([&mut self.last]) {
                if index < page.len {
                    page.len -= 1;
                    break;
                }
                index -= page.len;
            }
        }
    }

    pub fn limit_to_first_window(&mut self) {
        if self.earlier.len() >= WINDOW_PAGES {
            self.trim_back();
            self.replies.items.shrink_to_fit();
            self.ids.shrink_to_fit();
            self.earlier.shrink_to_fit();
        }
    }

    fn trim_back(&mut self) {
        let mut end = self.replies.items.len();
        while self.earlier.len() >= WINDOW_PAGES
            && let Some(page) = self.earlier.pop_back()
        {
            self.replies.next = Some(self.last.number);
            end -= self.last.len;
            self.last = page;
        }
        for row in self.replies.items.drain(end..) {
            self.ids.remove(&row.id);
        }
    }

    pub fn extend(&mut self, page: NonZeroU32, mut incoming: Replies, retain_all: bool) {
        let prepend = self.previous() == Some(page);
        if !prepend && page <= self.last.number {
            return;
        }
        Self::prepare(page, &mut incoming, &mut self.ids);
        let page = ReplyPage { number: page, len: incoming.items.len() };
        if prepend {
            self.earlier.push_front(page);
            self.replies.items.splice(..0, incoming.items);
        } else {
            self.earlier.push_back(mem::replace(&mut self.last, page));
            self.replies.items.extend(incoming.items);
            self.replies.next = incoming.next;
        }
        if retain_all || self.earlier.len() < WINDOW_PAGES {
            return;
        }
        if prepend {
            self.trim_back();
        } else {
            let excess = self.earlier.len() + 1 - WINDOW_PAGES;
            let count = self.earlier.drain(..excess).map(|page| page.len).sum::<usize>();
            for row in self.replies.items.drain(..count) {
                self.ids.remove(&row.id);
            }
        }
    }
}
