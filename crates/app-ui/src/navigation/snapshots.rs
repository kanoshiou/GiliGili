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
    #[cfg(test)]
    Fixture(usize),
}

impl PageSnapshot {
    fn estimated_bytes(&self) -> usize {
        match self {
            Self::Detail(snapshot) => snapshot.estimated_bytes(),
            Self::Live(snapshot) => snapshot.estimated_bytes(),
            #[cfg(test)]
            Self::Fixture(bytes) => *bytes,
        }
    }
}

struct Cached {
    key: VisitKey,
    value: Rc<PageSnapshot>,
    bytes: usize,
    revision: SnapshotRevision,
}

#[derive(Default)]
pub(crate) struct PageSnapshotCache {
    pages: VecDeque<Cached>,
    next: u64,
}

impl Global for PageSnapshotCache {}

impl PageSnapshotCache {
    fn insert(&mut self, key: VisitKey, snapshot: PageSnapshot) -> Option<SnapshotRevision> {
        let bytes = snapshot.estimated_bytes();
        self.pages.retain(|page| page.key != key);
        if bytes > MAX_BYTES {
            return None;
        }
        let revision = SnapshotRevision(self.next);
        self.next = self.next.wrapping_add(1);
        self.pages
            .push_back(Cached { key, value: Rc::new(snapshot), bytes, revision });
        self.trim();
        Some(revision)
    }

    fn touch(&mut self, key: VisitKey) -> Option<Rc<PageSnapshot>> {
        let index = self.pages.iter().position(|page| page.key == key)?;
        let page = self.pages.remove(index)?;
        let value = page.value.clone();
        self.pages.push_back(page);
        Some(value)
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

    #[cfg(feature = "memory-soak")]
    pub(crate) fn usage(cx: &App) -> (usize, usize) {
        cx.try_global::<Self>().map_or((0, 0), |cache| {
            (cache.pages.len(), cache.pages.iter().map(|page| page.bytes).sum())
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
        cx.default_global::<Self>().insert(key, snapshot)
    }

    pub(crate) fn get(key: VisitKey, cx: &mut App) -> Option<Rc<PageSnapshot>> {
        Self::get_mut(cx)?.touch(key)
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
            .pages
            .iter_mut()
            .find(|page| page.key == key && page.revision == revision)
        else {
            return;
        };
        if let Some(PageSnapshot::Detail(snapshot)) = Rc::get_mut(&mut entry.value) {
            snapshot.set_poster(jpeg);
            entry.bytes = snapshot.estimated_bytes();
            cache.trim();
        }
    }

    pub(crate) fn retain_for_window(window: WindowId, retain: impl FnMut(u64) -> bool, cx: &mut App) {
        let Some(cache) = Self::get_mut(cx) else {
            return;
        };
        let mut retain = retain;
        cache
            .pages
            .retain(|page| page.key.window != window || retain(page.key.id));
    }

    pub(crate) fn clear(cx: &mut App) {
        if let Some(cache) = Self::get_mut(cx) {
            cache.pages.clear();
        }
    }

    fn get_mut(cx: &mut App) -> Option<&mut Self> {
        cx.has_global::<Self>().then(|| cx.global_mut::<Self>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: usize) -> VisitKey {
        VisitKey { window: WindowId::from(1), id: id as u64 }
    }

    #[test]
    fn touching_a_recent_visit_keeps_it_through_count_eviction() {
        let mut cache = PageSnapshotCache::default();
        for id in 0..MAX_PAGES {
            cache.insert(key(id), PageSnapshot::Fixture(1));
        }
        assert!(cache.touch(key(0)).is_some());
        cache.insert(key(MAX_PAGES), PageSnapshot::Fixture(1));
        assert!(cache.touch(key(1)).is_none());
        assert!(cache.touch(key(0)).is_some());
        assert_eq!(cache.pages.len(), MAX_PAGES);
    }

    #[test]
    fn the_budget_counts_payloads_and_updates_have_distinct_revisions() {
        let mut cache = PageSnapshotCache::default();
        let old = cache.insert(key(0), PageSnapshot::Fixture(MAX_BYTES / 2));
        cache.insert(key(1), PageSnapshot::Fixture(MAX_BYTES / 2));
        let new = cache.insert(key(0), PageSnapshot::Fixture(MAX_BYTES / 2 + 1));
        assert_ne!(old.map(|r| r.0), new.map(|r| r.0));
        assert!(cache.touch(key(1)).is_none());
        assert_eq!(cache.touch(key(0)).unwrap().estimated_bytes(), MAX_BYTES / 2 + 1);
        assert!(cache.insert(key(2), PageSnapshot::Fixture(MAX_BYTES + 1)).is_none());
        assert!(cache.touch(key(0)).is_some());
    }
}
