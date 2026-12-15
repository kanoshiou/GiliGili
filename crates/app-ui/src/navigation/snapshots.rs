use std::{collections::VecDeque, rc::Rc, sync::Arc};

use gpui_kit::{App, Global, WindowId};

use crate::{detail::DetailSnapshot, live_view::LiveSnapshot};

use super::VisitKey;

const MAX_PAGES: usize = 8;
const MAX_BYTES: usize = 5 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SnapshotRevision(u64);

pub(crate) enum PageSnapshot {
    Detail(Box<DetailSnapshot>),
    Live(Box<LiveSnapshot>),
}

impl PageSnapshot {
    fn estimated_bytes(&self) -> usize {
        match self {
            Self::Detail(snapshot) => snapshot.estimated_bytes(),
            Self::Live(snapshot) => snapshot.estimated_bytes(),
        }
    }
}

struct Cached<K, V> {
    key: K,
    value: V,
    bytes: usize,
    revision: SnapshotRevision,
}

struct Lru<K, V> {
    pages: VecDeque<Cached<K, V>>,
    next: u64,
}

impl<K: Eq, V> Lru<K, V> {
    fn insert(&mut self, key: K, value: V, bytes: usize) -> Option<SnapshotRevision> {
        self.pages.retain(|page| page.key != key);
        if bytes > MAX_BYTES {
            return None;
        }
        let revision = SnapshotRevision(self.next);
        self.next = self.next.wrapping_add(1);
        self.pages.push_back(Cached { key, value, bytes, revision });
        self.trim();
        Some(revision)
    }

    fn touch(&mut self, key: &K) -> Option<&V> {
        let index = self.pages.iter().position(|page| &page.key == key)?;
        let page = self.pages.remove(index)?;
        self.pages.push_back(page);
        self.pages.back().map(|page| &page.value)
    }

    fn trim(&mut self) {
        let mut bytes = self.pages.iter().map(|page| page.bytes).sum::<usize>();
        while self.pages.len() > MAX_PAGES || bytes > MAX_BYTES {
            let Some(page) = self.pages.pop_front() else {
                break;
            };
            bytes -= page.bytes;
        }
    }
}

pub(crate) struct PageSnapshotCache(Lru<VisitKey, Rc<PageSnapshot>>);

impl Default for PageSnapshotCache {
    fn default() -> Self {
        Self(Lru { pages: VecDeque::new(), next: 0 })
    }
}

impl Global for PageSnapshotCache {}

impl PageSnapshotCache {
    #[cfg(feature = "memory-soak")]
    pub(crate) fn usage(cx: &App) -> (usize, usize) {
        cx.try_global::<Self>().map_or((0, 0), |cache| {
            (cache.0.pages.len(), cache.0.pages.iter().map(|page| page.bytes).sum())
        })
    }

    pub(crate) fn new_snapshot(
        key: VisitKey,
        snapshot: PageSnapshot,
        cx: &mut App,
    ) -> Option<SnapshotRevision> {
        if ui_core::services::CachePolicy::constrained(cx) {
            return None;
        }
        let bytes = snapshot.estimated_bytes();
        cx.default_global::<Self>().0.insert(key, Rc::new(snapshot), bytes)
    }

    pub(crate) fn get(key: VisitKey, cx: &mut App) -> Option<Rc<PageSnapshot>> {
        Self::get_mut(cx)?.0.touch(&key).cloned()
    }

    pub(crate) fn attach_poster(
        key: VisitKey,
        revision: SnapshotRevision,
        jpeg: Arc<[u8]>,
        cx: &mut App,
    ) {
        let Some(cache) = Self::get_mut(cx) else {
            return;
        };
        let Some(entry) = cache
            .0
            .pages
            .iter_mut()
            .find(|page| page.key == key && page.revision == revision)
        else {
            return;
        };
        if let Some(PageSnapshot::Detail(snapshot)) = Rc::get_mut(&mut entry.value) {
            snapshot.set_poster(jpeg);
            entry.bytes = snapshot.estimated_bytes();
            cache.0.trim();
        }
    }

    pub(crate) fn retain_for_window(window: WindowId, retain: impl FnMut(u64) -> bool, cx: &mut App) {
        let Some(cache) = Self::get_mut(cx) else {
            return;
        };
        let mut retain = retain;
        cache
            .0
            .pages
            .retain(|page| page.key.window != window || retain(page.key.id));
    }

    pub(crate) fn clear(cx: &mut App) {
        if let Some(cache) = Self::get_mut(cx) {
            cache.0.pages.clear();
        }
    }

    fn get_mut(cx: &mut App) -> Option<&mut Self> {
        cx.has_global::<Self>().then(|| cx.global_mut::<Self>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_a_recent_visit_keeps_it_through_count_eviction() {
        let mut cache = Lru { pages: VecDeque::new(), next: 0 };
        for key in 0..MAX_PAGES {
            cache.insert(key, key, 1);
        }
        assert_eq!(cache.touch(&0), Some(&0));
        cache.insert(MAX_PAGES, MAX_PAGES, 1);
        assert_eq!(cache.touch(&1), None);
        assert_eq!(cache.touch(&0), Some(&0));
        assert_eq!(cache.pages.len(), MAX_PAGES);
    }

    #[test]
    fn the_budget_counts_payloads_and_updates_have_distinct_revisions() {
        let mut cache = Lru { pages: VecDeque::new(), next: 0 };
        let old = cache.insert(0, "old", MAX_BYTES / 2);
        cache.insert(1, "other", MAX_BYTES / 2);
        let new = cache.insert(0, "new", MAX_BYTES / 2 + 1);
        assert_ne!(old.map(|r| r.0), new.map(|r| r.0));
        assert_eq!(cache.touch(&1), None);
        assert_eq!(cache.touch(&0), Some(&"new"));
        assert!(cache.insert(2, "oversized", MAX_BYTES + 1).is_none());
        assert_eq!(cache.touch(&0), Some(&"new"));
    }
}
