use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use app_core::comments::{Comment, Pin};
use ui_core::snapshot::Load;
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Size, StyleRefinement, TextStyle, WeakEntity,
    Window, canvas, div, prelude::*, px, size,
};

use super::{CommentsPresentation, CommentsView, Id};

#[derive(Default)]
pub(super) struct FeedLayout {
    rows: RefCell<HashMap<Id, CachedRow>>,
    visibility: RefCell<Vec<(Id, bool)>>,
    relayout_pending: Rc<Cell<bool>>,
}

struct CachedRow {
    retained: bool,
    focus: FocusHandle,
    layout: Rc<Layout>,
    presentation: Presentation,
}

#[derive(Clone, PartialEq)]
struct Presentation {
    width: Pixels,
    viewport_width: Pixels,
    rem: Pixels,
    fold_lines: u16,
    expanded: bool,
    separated: bool,
    has_thread: bool,
    has_replies: bool,
    pinned: bool,
    replying: bool,
    notice: Option<String>,
}

#[derive(Default)]
struct Layout {
    dimensions: Cell<Option<Size<Pixels>>>,
    bounds: Cell<Option<Bounds<Pixels>>>,
    text_style: RefCell<Option<TextStyle>>,
}

#[derive(Clone)]
pub(super) struct ViewportRow {
    owner: WeakEntity<CommentsView>,
    id: Id,
    source: RowSource,
    focus: FocusHandle,
    layout: Rc<Layout>,
    relayout_pending: Rc<Cell<bool>>,
    separated: bool,
    live: bool,
    reveal: bool,
    history_top: Option<f32>,
    scroll_presentation: CommentsPresentation,
}

impl FeedLayout {
    pub(super) fn invalidate_filter(&mut self) {
        self.visibility.get_mut().clear();
    }

    pub(super) fn history_anchor(
        &self,
        rows: &[&Comment],
        viewport: Bounds<Pixels>,
    ) -> Option<(Id, f32)> {
        let layout = self.rows.borrow();
        rows.iter().find_map(|row| {
            let bounds = layout.get(&row.id)?.layout.bounds.get()?;
            bounds
                .intersects(&viewport)
                .then(|| (row.id, f32::from(bounds.top() - viewport.top())))
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum RowSource {
    Page(usize),
    Sent(usize),
    Thread,
}

impl RowSource {
    fn get(self, view: &CommentsView) -> Option<&Comment> {
        match self {
            Self::Page(index) => match &view.page {
                Load::Ready(page) => page.items.get(index),
                _ => None,
            },
            Self::Sent(index) => view.sent.rows().get(index),
            Self::Thread => match &view.inline_thread()?.data {
                Load::Ready(data) => Some(&data.replies.root),
                _ => None,
            },
        }
    }
}

impl CommentsView {
    pub(super) fn feed_entries(&self) -> Vec<(RowSource, &Comment)> {
        if self.sent.active() {
            return self
                .sent
                .rows()
                .iter()
                .enumerate()
                .map(|(i, row)| (RowSource::Sent(i), row))
                .collect();
        }
        let rows = match &self.page {
            Load::Ready(page) => page.items.as_slice(),
            _ => &[],
        };
        let root = self.inline_thread().map(|thread| thread.root);
        let mut entries = Vec::with_capacity(rows.len() + usize::from(root.is_some()));
        if let Some(row) = RowSource::Thread.get(self)
            && !rows.iter().any(|item| item.id == row.id)
        {
            entries.push((RowSource::Thread, row));
        }
        let mut visibility = self.feed_layout.visibility.borrow_mut();
        visibility.truncate(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let visible = match visibility.get_mut(index) {
                Some((id, visible)) if *id == row.id => *visible,
                entry => {
                    let visible = self.visible(row);
                    if let Some(entry) = entry {
                        *entry = (row.id, visible);
                    } else {
                        visibility.push((row.id, visible));
                    }
                    visible
                }
            };
            if visible || self.selected == Some(row.id) || root == Some(row.id) {
                entries.push((RowSource::Page(index), row));
            }
        }
        if let Some(index) = entries.iter().position(|(_, row)| row.pin == Some(Pin::Owner)) {
            entries[..=index].rotate_right(1);
        }
        entries
    }

    pub(super) fn feed_elements(
        &self,
        visible: Vec<(RowSource, &Comment)>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<ViewportRow> {
        let viewport_width = window.viewport_size().width;
        let width = self.content_width(window);
        let root = self.inline_thread().map(|thread| thread.root);
        let keyboard_target = self.keyboard_row_to_reveal(window);
        let mut cached = self.feed_layout.rows.borrow_mut();
        let count = visible.len();
        let rows = visible
            .into_iter()
            .enumerate()
            .map(|(index, (source, row))| {
                let id = row.id;
                let separated = index + 1 < count;
                let has_thread = root == Some(id);
                let presentation = Presentation {
                    width,
                    viewport_width,
                    rem: window.rem_size(),
                    fold_lines: self.prefs.fold_lines,
                    expanded: self.expanded.contains(&id),
                    separated,
                    has_thread,
                    has_replies: row.reply_count > 0,
                    pinned: row.pin.is_some(),
                    replying: self.composers.replying_to(id),
                    notice: self
                        .row_notice
                        .as_ref()
                        .filter(|(target, _)| *target == id)
                        .map(|(_, notice)| notice.clone()),
                };
                let entry = cached.entry(id).or_insert_with(|| CachedRow {
                    retained: true,
                    layout: Rc::default(),
                    focus: cx.focus_handle(),
                    presentation: presentation.clone(),
                });
                entry.retained = true;
                if entry.presentation != presentation {
                    entry.presentation = presentation;
                    entry.layout = Rc::default();
                }
                ViewportRow {
                    owner: cx.weak_entity(),
                    id,
                    source,
                    focus: entry.focus.clone(),
                    layout: entry.layout.clone(),
                    relayout_pending: self.feed_layout.relayout_pending.clone(),
                    separated,
                    live: has_thread || self.composers.replying_to(id) || self.selected == Some(id),
                    reveal: keyboard_target == Some(id),
                    scroll_presentation: self.scroll.presentation,
                    history_top: self
                        .history_anchor
                        .filter(|(anchor, _)| *anchor == id)
                        .map(|(_, top)| top),
                }
            })
            .collect();
        cached.retain(|_, entry| std::mem::take(&mut entry.retained));
        rows
    }
}

impl ViewportRow {
    fn build(&self, window: &Window, cx: &mut App) -> AnyElement {
        self.owner
            .update(cx, |view, cx| {
                let Some(row) = self.source.get(view).filter(|row| row.id == self.id) else {
                    return div().into_any_element();
                };
                view.feed_row(row, self.separated, window, cx)
            })
            .unwrap_or_else(|_| div().into_any_element())
    }

    fn measure(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> AnyElement {
        let mut element = self.build(window, cx);
        let measured = element.layout_as_root(
            size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MaxContent),
            window,
            cx,
        );
        if bounds.size != measured {
            self.layout.dimensions.set(Some(measured));
            self.request_relayout(window);
        }
        element.prepaint_at(bounds.origin, window, cx);
        element
    }

    fn request_relayout(&self, window: &mut Window) {
        if !self.relayout_pending.replace(true) {
            let pending = self.relayout_pending.clone();
            let owner = self.owner.clone();
            window.on_next_frame(move |_, cx| {
                pending.set(false);
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        }
    }
}

impl Element for ViewportRow {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(("comment-feed-row", self.id.get()).into())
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = window.text_style();
        if self.layout.text_style.borrow().as_ref() != Some(&style) {
            self.layout.dimensions.set(None);
            self.layout.text_style.replace(Some(style));
        }
        if !self.live
            && let Some(dimensions) = self.layout.dimensions.get()
        {
            let node = div()
                .w_full()
                .h(dimensions.height)
                .into_any_element()
                .request_layout(window, cx);
            (node, None)
        } else {
            let mut row = self.build(window, cx);
            (row.request_layout(window, cx), Some(row))
        }
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        row: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.layout.bounds.set(Some(bounds));
        if let Some(top) = self.history_top {
            let owner = self.owner.clone();
            let id = self.id;
            let current_top = bounds.top();
            let presentation = self.scroll_presentation;
            window.on_next_frame(move |window, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.scroll.presentation == presentation
                        && view.history_anchor.take_if(|(anchor, _)| *anchor == id).is_some()
                    {
                        let scroll = &view.scroll.active().target;
                        scroll.shift(px(top) - (current_top - scroll.bounds().top()));
                        window.refresh();
                        cx.notify();
                    }
                });
            });
        }
        let interactive = self.reveal || self.live || self.focus.contains_focused(window, cx);
        let visible = interactive || bounds.intersects(&window.content_mask().bounds);
        if row.is_some() {
            self.layout.dimensions.set(Some(bounds.size));
        } else if self
            .layout
            .dimensions
            .get()
            .is_some_and(|size| size.width != bounds.size.width)
        {
            self.layout.dimensions.set(None);
            self.request_relayout(window);
        }
        if !visible {
            *row = None;
            return;
        }
        window.set_focus_handle(&self.focus, cx);
        if interactive || window.is_a11y_active() {
            if let Some(element) = row.as_mut() {
                element.prepaint(window, cx);
            } else {
                *row = Some(self.measure(bounds, window, cx));
            }
            return;
        }
        let current = self.clone();
        let mut element = window.cached_element(
            "visible-comment",
            StyleRefinement::default().w(bounds.size.width).h(bounds.size.height),
            cx,
            move |_, _| {
                canvas(
                    move |bounds, window, cx| current.measure(bounds, window, cx),
                    |_, mut element, window, cx| element.paint(window, cx),
                )
                .size_full()
            },
        );
        element.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        *row = Some(element);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        row: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(row) = row {
            row.paint(window, cx);
        }
    }
}
