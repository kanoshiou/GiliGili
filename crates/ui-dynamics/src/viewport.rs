use app_core::dynamics::DynamicId;
use gpui_kit::{ListAlignment, ListOffset, ListState, px};

use super::{FeedRow, FeedRows};

#[derive(PartialEq, Eq)]
enum Identity {
    Post(DynamicId),
    Folded(String),
}

struct VisibleRow {
    position: usize,
    identity: Identity,
}

impl VisibleRow {
    fn new(position: usize, row: &FeedRow) -> Self {
        let identity = match row {
            FeedRow::Post(post) => Identity::Post(post.id),
            FeedRow::Folded(label) => Identity::Folded(label.clone()),
        };
        Self { position, identity }
    }
}

pub(super) struct Viewport {
    pub(super) state: ListState,
    rows: Vec<VisibleRow>,
    projected_end: Option<usize>,
    pub(super) resume: Option<(DynamicId, f32)>,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            state: ListState::new(2, ListAlignment::Top, px(480.)),
            rows: Vec::new(),
            projected_end: None,
            resume: None,
        }
    }
}

impl Viewport {
    pub(super) fn invalidate(&mut self) {
        self.projected_end = None;
    }

    pub(super) fn reset(&mut self) {
        self.resume = None;
        self.state.reset(2);
        self.rows.clear();
        self.invalidate();
    }

    pub(super) fn anchor(&self) -> Option<(DynamicId, f32)> {
        let offset = self.state.logical_scroll_top();
        let row = self.rows.get(offset.item_ix.checked_sub(1)?)?;
        match row.identity {
            Identity::Post(id) => Some((id, offset.offset_in_item.into())),
            Identity::Folded(_) => None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn position(&self, item_ix: usize) -> Option<usize> {
        self.rows.get(item_ix.checked_sub(1)?).map(|row| row.position)
    }

    pub(super) fn sync(&mut self, items: &FeedRows, allows: impl Fn(&FeedRow) -> bool) {
        let end = items.len();
        let added = |start| {
            items
                .iter_from(start)
                .filter(|(_, row)| allows(row))
                .map(|(position, row)| VisibleRow::new(position, row))
        };
        if let Some(start) = self.projected_end.replace(end) {
            if start != end {
                let status = self.len() + 1;
                self.rows.extend(added(start));
                let count = self.len() + 1 - status;
                if count > 0 {
                    self.state.splice(status..status, count);
                }
            }
        } else {
            self.replace(added(0).collect());
        }
        if end > 0
            && let Some((id, offset)) = self.resume.take()
            && let Some(index) = self.rows.iter().position(|row| row.identity == Identity::Post(id))
        {
            self.state
                .scroll_to(ListOffset { item_ix: index + 1, offset_in_item: px(offset) });
        }
    }

    fn replace(&mut self, rows: Vec<VisibleRow>) {
        let common = self
            .rows
            .iter()
            .zip(&rows)
            .take_while(|(a, b)| a.identity == b.identity)
            .count();
        if common != self.len() || common != rows.len() {
            let suffix = self.rows[common..]
                .iter()
                .rev()
                .zip(rows[common..].iter().rev())
                .take_while(|(a, b)| a.identity == b.identity)
                .count();
            let anchor = self.state.logical_scroll_top();
            let anchored = anchor
                .item_ix
                .checked_sub(1)
                .and_then(|index| self.rows.get(index))
                .and_then(|old| {
                    rows.binary_search_by_key(&old.position, |row| row.position)
                        .ok()
                        .filter(|&index| rows[index].identity == old.identity)
                        .or_else(|| rows.iter().position(|row| row.identity == old.identity))
                });
            self.state
                .splice(1 + common..1 + self.len() - suffix, rows.len() - common - suffix);
            if let Some(index) = anchored {
                let offset = ListOffset {
                    item_ix: index + 1,
                    offset_in_item: anchor.offset_in_item,
                };
                if self.state.logical_scroll_top() != offset {
                    self.state.scroll_to(offset);
                }
            }
        }
        self.rows = rows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::dynamics::FeedItem;

    fn append(rows: &mut FeedRows, range: std::ops::Range<usize>) {
        rows.extend(range.map(|index| FeedItem::Folded(index.to_string())).collect());
    }

    #[test]
    fn appending_checks_only_new_rows_and_preserves_the_visible_offset() {
        let mut viewport = Viewport::default();
        let mut rows = FeedRows::default();
        append(&mut rows, 0..600);
        viewport.sync(&rows, |_| true);
        viewport.state.clone().with_uniform_item_height(px(100.));
        viewport
            .state
            .scroll_to(ListOffset { item_ix: 501, offset_in_item: px(37.) });
        append(&mut rows, 600..620);
        viewport.sync(&rows, |row| {
            assert!(matches!(row, FeedRow::Folded(label) if label.parse::<usize>().unwrap() >= 600));
            true
        });
        assert_eq!(
            viewport.state.logical_scroll_top(),
            ListOffset { item_ix: 501, offset_in_item: px(37.) }
        );
        assert_eq!(viewport.position(501), Some(500));
        assert_eq!(viewport.state.max_offset_for_scrollbar().y, px(60_200.));
    }

    #[test]
    fn filtering_preserves_the_visible_surviving_item() {
        let mut viewport = Viewport::default();
        let mut items = FeedRows::default();
        append(&mut items, 0..20);
        viewport.sync(&items, |_| true);
        viewport
            .state
            .scroll_to(ListOffset { item_ix: 11, offset_in_item: px(12.) });

        viewport.invalidate();
        viewport.sync(
            &items,
            |item| matches!(item, FeedRow::Folded(label) if label.parse::<usize>().unwrap() >= 5),
        );
        assert_eq!(viewport.position(1), Some(5));
        assert_eq!(
            viewport.state.logical_scroll_top(),
            ListOffset { item_ix: 6, offset_in_item: px(12.) }
        );
    }

    #[test]
    fn filtered_empty_pages_keep_a_renderable_header_and_status() {
        let mut viewport = Viewport::default();
        let mut rows = FeedRows::default();
        append(&mut rows, 0..20);
        viewport.sync(&rows, |_| false);
        assert_eq!(viewport.len(), 0);
        assert_eq!(viewport.state.item_count(), 2);
        append(&mut rows, 20..40);
        viewport.sync(&rows, |_| false);
        assert_eq!(viewport.len(), 0);
        assert_eq!(viewport.state.item_count(), 2);
        viewport.reset();
        assert_eq!(viewport.state.logical_scroll_top(), ListOffset::default());
    }

    #[test]
    fn appending_splices_before_the_anchored_status_row() {
        let mut viewport = Viewport::default();
        let mut rows = FeedRows::default();
        append(&mut rows, 0..3);
        viewport.sync(&rows, |_| true);
        viewport
            .state
            .scroll_to(ListOffset { item_ix: 4, offset_in_item: px(2.) });
        append(&mut rows, 3..5);
        viewport.sync(&rows, |_| true);
        assert_eq!(viewport.state.item_count(), 7);
        assert_eq!(
            viewport.state.logical_scroll_top(),
            ListOffset { item_ix: 6, offset_in_item: px(2.) }
        );
    }
}
