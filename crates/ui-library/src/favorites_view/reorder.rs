use std::{collections::HashSet, num::NonZeroU64};

use app_core::favorites::{FavoriteResource, Folder, ResourceId, ResourceKind};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Window,
    base::{Transition, TransitionState},
    component::ActiveTheme,
    point, px,
};

use super::{FavoritesView, Panel};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OrderKey {
    Folder(NonZeroU64),
    Resource(ResourceId),
}

impl OrderKey {
    pub(super) fn element_id(self) -> ElementId {
        let (name, id) = match self {
            Self::Folder(id) => ("favorite-order-folder".into(), id),
            Self::Resource(resource) => (
                match resource.kind {
                    ResourceKind::Video => "favorite-order-video".into(),
                    ResourceKind::Audio => "favorite-order-audio".into(),
                    ResourceKind::Episode => "favorite-order-episode".into(),
                    ResourceKind::Other(kind) => format!("favorite-order-other-{kind}").into(),
                },
                resource.id,
            ),
        };
        ElementId::NamedInteger(name, id.get())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Up,
    Down,
}

impl Direction {
    pub(super) const ALL: [Self; 2] = [Self::Up, Self::Down];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Up => "上移",
            Self::Down => "下移",
        }
    }
}

pub(super) trait OrderItem {
    fn key(&self) -> OrderKey;

    fn movable(&self) -> bool {
        true
    }
}

impl OrderItem for Folder {
    fn key(&self) -> OrderKey {
        OrderKey::Folder(self.id)
    }

    fn movable(&self) -> bool {
        !self.is_default()
    }
}

impl OrderItem for (ResourceId, FavoriteResource) {
    fn key(&self) -> OrderKey {
        OrderKey::Resource(self.0)
    }
}

pub(super) struct OrderList<T> {
    pub(super) items: Vec<T>,
    pub(super) revision: usize,
    reveal: Option<OrderKey>,
}

impl<T: OrderItem> OrderList<T> {
    pub(super) fn new(mut items: Vec<T>) -> Self {
        let mut ids = HashSet::with_capacity(items.len());
        items.retain(|item| ids.insert(item.key().element_id()));
        Self { items, revision: 0, reveal: None }
    }

    pub(super) fn destination(&self, index: usize, direction: Direction) -> Option<usize> {
        let next = match direction {
            Direction::Up => index.checked_sub(1)?,
            Direction::Down => index + 1,
        };
        (self.items[index].movable() && self.items.get(next)?.movable()).then_some(next)
    }

    fn position(&self, key: OrderKey) -> Option<usize> {
        self.items.iter().position(|item| item.key() == key)
    }

    pub(super) fn take_reveal(&mut self) -> Option<usize> {
        let key = self.reveal.take()?;
        self.position(key)
    }

    fn move_item(&mut self, key: OrderKey, direction: Direction, keyboard: bool) -> Option<usize> {
        let index = self.position(key)?;
        let next = self.destination(index, direction)?;
        self.items.swap(index, next);
        self.revision += 1;
        if keyboard {
            self.reveal = Some(key);
        }
        Some(next)
    }
}

impl FavoritesView {
    pub(super) fn move_order_item(
        &mut self,
        key: OrderKey,
        direction: Direction,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
            return;
        }
        let moved = match self.panel.as_mut() {
            Some(Panel::FolderOrder(order)) => order.move_item(key, direction, keyboard),
            Some(Panel::ResourceOrder { order, .. }) => order.move_item(key, direction, keyboard),
            _ => return,
        };
        if moved.is_some() {
            cx.notify();
        }
    }
}

pub(super) struct OrderRow {
    pub(super) id: ElementId,
    pub(super) revision: usize,
    pub(super) child: AnyElement,
}

struct RowPosition {
    revision: usize,
    y: Pixels,
    target: Pixels,
    transition: TransitionState<Pixels>,
}

impl Element for OrderRow {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else {
            self.child.prepaint(window, cx);
            return;
        };
        let y = bounds.origin.y - window.pixel_snap_point(window.element_offset()).y;
        let offset = window.with_element_state(id, |position: Option<RowPosition>, window| {
            let mut position = position.unwrap_or_else(|| RowPosition {
                revision: self.revision,
                y,
                target: px(0.),
                transition: TransitionState::default(),
            });
            if position.revision != self.revision {
                position.target += y - position.y;
                position.revision = self.revision;
            }
            position.y = y;
            let policy = Transition::new(cx.theme().motion_tokens().duration_hover);
            let sample = position.transition.sample(position.target, policy, window, cx);
            (sample.value - position.target, position)
        });
        window.with_element_offset(point(px(0.), offset), |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_moves_follow_the_folder_and_stop_at_boundaries() {
        let folders = [1, 2, 3, 2, 4].map(|id| Folder {
            id: NonZeroU64::new(id).unwrap(),
            owner: None,
            title: String::new(),
            intro: String::new(),
            cover: None,
            media_count: 0,
            contains_video: false,
            subscribed: None,
            default_folder: id == 1,
            public: false,
        });
        let default = folders[0].key();
        let moved = folders[1].key();
        let mut order = OrderList::new(folders.into());

        assert_eq!(order.move_item(default, Direction::Down, true), None);
        assert_eq!(order.move_item(moved, Direction::Up, true), None);
        assert_eq!(order.move_item(moved, Direction::Down, true), Some(2));
        assert_eq!(order.move_item(moved, Direction::Down, true), Some(3));
        assert_eq!(order.move_item(moved, Direction::Down, true), None);
        assert_eq!(order.take_reveal(), Some(3));

        let ids: Vec<_> = order.items.iter().map(|folder| folder.id.get()).collect();
        assert_eq!(ids, [1, 3, 4, 2]);
    }
}
