use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Bounds, Canvas, Context, Div, ListOffset, ListState, Pixels, Point, ScrollAnchor, ScrollHandle,
    Stateful, Window, base::ElementExt, canvas, prelude::*, px,
};
use ui_core::snapshot::Load;

use super::{CommentsView, Panel, ScrollBinding, Thread};

const THREAD_VIEWPORT_FRACTION: f32 = 0.55;
const THREAD_REVEAL_DURATION: Duration = Duration::from_millis(180);

#[derive(Clone)]
pub(super) enum Target {
    Area(ScrollHandle),
    List(ListState),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Position {
    Area(Point<Pixels>),
    List(ListOffset),
}

impl Target {
    pub(super) fn area(&self) -> &ScrollHandle {
        match self {
            Self::Area(handle) => handle,
            Self::List(_) => unreachable!(),
        }
    }

    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        match self {
            Self::Area(handle) => handle.bounds(),
            Self::List(list) => list.viewport_bounds(),
        }
    }

    pub(super) fn position(&self) -> Position {
        match self {
            Self::Area(handle) => Position::Area(handle.offset()),
            Self::List(list) => Position::List(list.logical_scroll_top()),
        }
    }

    pub(super) fn restore(&self, position: Position) {
        match (self, position) {
            (Self::Area(handle), Position::Area(offset)) => handle.set_offset(offset),
            (Self::List(list), Position::List(offset)) => list.scroll_to(offset),
            _ => unreachable!(),
        }
    }

    fn center_card(&self, card: Bounds<Pixels>) {
        let viewport = self.bounds();
        let space = (viewport.size.height - card.size.height).max(Pixels::ZERO);
        self.shift(viewport.top() + space * 0.5 - card.top());
    }

    fn reveal(&self, row: Bounds<Pixels>, window: &mut Window) {
        let viewport = self.bounds();
        let to_top = viewport.top() - row.top();
        let to_bottom = viewport.bottom() - row.bottom();
        let delta = to_bottom.min(Pixels::ZERO).max(to_top);
        if delta != Pixels::ZERO {
            self.shift(delta);
            window.refresh();
        }
    }

    pub(super) fn shift(&self, delta: Pixels) {
        match self {
            Self::Area(handle) => {
                let mut offset = handle.offset();
                offset.y = (offset.y + delta).clamp(-handle.max_offset().y, Pixels::ZERO);
                handle.set_offset(offset);
            }
            Self::List(list) => list.scroll_by(-delta),
        }
    }
}

impl ScrollBinding {
    pub(super) fn thread_viewport(&self, window: &Window) -> (Pixels, Canvas<()>) {
        let height = thread_height(self.viewport_height.get(), window);
        let viewport_height = self.viewport_height.clone();
        let target = self.target.clone();
        let measurement = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let measured = target.bounds().size.height;
                viewport_height.set(measured);
                if thread_height(measured, window) != height {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
        );
        (height, measurement)
    }
}

fn thread_height(viewport_height: Pixels, window: &Window) -> Pixels {
    let height = if viewport_height > Pixels::ZERO {
        viewport_height
    } else {
        window.viewport_size().height
    };
    (height * THREAD_VIEWPORT_FRACTION).min(px(480.))
}

pub(super) struct OpenReveal {
    position: Cell<Position>,
    motion: Cell<Option<RevealMotion>>,
}

#[derive(Clone, Copy)]
struct RevealMotion {
    start: Instant,
    distance: Pixels,
    applied: Pixels,
}

impl OpenReveal {
    pub(super) fn new(position: Position) -> Self {
        Self {
            position: Cell::new(position),
            motion: Cell::new(None),
        }
    }

    fn advance(&self, row: Bounds<Pixels>, target: &Target, window: &mut Window, cx: &mut App) -> bool {
        if target.position() != self.position.get() {
            return false;
        }
        let viewport = target.bounds();
        if viewport.is_empty() {
            return false;
        }
        let now = cx.background_executor().now();
        let motion = self.motion.get().unwrap_or(RevealMotion {
            start: now,
            distance: (viewport.bottom() - row.bottom()).min(Pixels::ZERO),
            applied: Pixels::ZERO,
        });
        if motion.distance == Pixels::ZERO {
            return false;
        }
        let progress = if cx.reduce_motion() {
            1.
        } else {
            (now.duration_since(motion.start).as_secs_f32() / THREAD_REVEAL_DURATION.as_secs_f32())
                .min(1.)
        };
        let applied = motion.distance * (1. - (1. - progress).powi(3));
        target.shift(applied - motion.applied);
        self.position.set(target.position());
        self.motion.set(Some(RevealMotion { applied, ..motion }));
        window.refresh();
        progress < 1.
    }
}

impl CommentsView {
    pub(super) fn reveal_marker(
        &self,
        scroll: Target,
        cx: &Context<Self>,
        take_request: impl FnOnce(&mut Self, &Window) -> bool + 'static,
    ) -> Canvas<()> {
        let owner = cx.weak_entity();
        let presentation = self.scroll.presentation;
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let offset = scroll.position();
                window.on_next_frame(move |window, cx| {
                    let _ = owner.update(cx, |view, _| {
                        if view.scroll.presentation == presentation
                            && take_request(view, window)
                            && scroll.position() == offset
                        {
                            scroll.reveal(bounds, window);
                        }
                    });
                });
            },
        )
    }

    pub(super) fn track_selected_card(
        &self,
        card: Stateful<Div>,
        id: super::Id,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let owner = cx.weak_entity();
        let presentation = self.scroll.presentation;
        card.on_prepaint(move |bounds, window, _| {
            window.on_next_frame(move |window, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.scroll.presentation != presentation
                        || view.pending_reveal != Some(id)
                        || view.selected != Some(id)
                    {
                        return;
                    }
                    let target = &view.scroll.active().target;
                    if target.bounds().is_empty() || bounds.is_empty() {
                        return;
                    }
                    target.center_card(bounds);
                    view.pending_reveal = None;
                    window.refresh();
                    cx.notify();
                });
            });
        })
    }

    pub(super) fn thread_reveal_marker(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<Canvas<()>> {
        if matches!(thread.data, Load::Loading) {
            return None;
        }
        let reveal = thread.open_reveal.clone()?;
        let owner = cx.weak_entity();
        let presentation = self.scroll.presentation;
        Some(canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                window.on_next_frame(move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        let Panel::Thread(thread) = &mut view.panel else {
                            return;
                        };
                        if thread
                            .open_reveal
                            .as_ref()
                            .is_some_and(|active| Rc::ptr_eq(active, &reveal))
                            && (view.scroll.presentation != presentation
                                || !reveal.advance(bounds, &view.scroll.active().target, window, cx))
                        {
                            thread.open_reveal = None;
                        }
                    });
                });
            },
        ))
    }
}

#[derive(Clone)]
pub(super) enum Anchor {
    Area(ScrollAnchor),
    List { list: ListState, top: Rc<Cell<Option<Pixels>>> },
}

impl Anchor {
    pub(super) fn new(target: &Target) -> Self {
        match target {
            Target::Area(handle) => Self::Area(ScrollAnchor::for_handle(handle.clone())),
            Target::List(list) => Self::List { list: list.clone(), top: Rc::new(Cell::new(None)) },
        }
    }

    pub(super) fn attach(&self, element: Stateful<Div>) -> Stateful<Div> {
        match self {
            Self::Area(anchor) => element.anchor_scroll(Some(anchor.clone())),
            Self::List { top, .. } => {
                let top = top.clone();
                element.on_prepaint(move |bounds, _, _| {
                    top.set(Some(bounds.top()));
                })
            }
        }
    }

    pub(super) fn scroll_to(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Area(anchor) => anchor.scroll_to(window, cx),
            Self::List { list, top } => {
                let list = list.clone();
                let top = top.clone();
                window.on_next_frame(move |_, _| {
                    if let Some(top) = top.get() {
                        list.scroll_by(top - list.viewport_bounds().top());
                    }
                });
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ReplyScroll {
    pub overscroll: ui_kit::ui::scroll_latch::Overscroll,
    seek: Rc<Cell<Option<usize>>>,
    requested: Rc<Cell<Option<usize>>>,
    drag: Rc<Cell<Option<Pixels>>>,
    backwards: Rc<Cell<bool>>,
}

impl ReplyScroll {
    pub fn begin_seek(&self, index: usize) {
        self.requested.set(Some(index));
    }

    pub fn finish_seek(&self) {
        self.requested.set(None);
    }
}

#[derive(Clone)]
pub(super) struct ReplyScrollbar {
    list: ListState,
    scroll: ReplyScroll,
    start: usize,
    total: usize,
    row_height: Pixels,
    before: Option<std::num::NonZeroU32>,
    after: Option<std::num::NonZeroU32>,
}

impl ReplyScrollbar {
    pub(super) fn new(thread: &Thread, data: &app_core::comments::ReplyWindow, rem: Pixels) -> Self {
        let len = thread.list.item_count();
        let paging = thread.time_list();
        let start = if paging { data.start() } else { 0 };
        let before = paging.then(|| data.previous()).flatten();
        let after = paging.then_some(data.replies.next).flatten();
        let total = if after.is_some() {
            let count = usize::try_from(data.replies.root.reply_count).unwrap_or(0);
            count
                .saturating_sub(data.replies.items.len().saturating_sub(len))
                .max(start + len)
        } else {
            start + len
        };
        Self {
            list: thread.list.clone(),
            scroll: thread.scroll.clone(),
            start,
            total,
            row_height: ui_kit::ui::rem(92.).to_pixels(rem),
            before,
            after,
        }
    }

    fn measured(&self) -> bool {
        self.before.is_none()
            && self.after.is_none()
            && self.list.item_count() <= super::render::INLINE_REPLY_LIMIT
    }

    fn max_offset(&self) -> Pixels {
        (self.row_height * self.total as f32 - self.list.viewport_bounds().size.height).max(px(0.))
    }

    fn near_edge(&self) -> Option<super::thread::Request> {
        use super::thread::Request;
        if self.scroll.drag.get().is_some() {
            return None;
        }
        if let Some(index) = self.scroll.seek.take() {
            self.scroll.backwards.set(index == self.total.saturating_sub(1));
            return Some(Request::Seek(index));
        }
        let viewport = self.list.viewport_bounds();
        let count = self.list.item_count();
        let top = self.list.logical_scroll_top().item_ix;
        let lead = (f32::from(viewport.size.height) / f32::from(self.row_height)).ceil() as usize;
        let near_end = top + lead * 2 >= count
            || self
                .list
                .bounds_for_item(count.checked_sub(1)?)
                .is_some_and(|last| last.bottom() <= viewport.bottom() + viewport.size.height);
        let near_start = top <= lead;
        if near_start != near_end {
            self.scroll.backwards.set(near_start);
        }
        if near_start && self.scroll.backwards.get() {
            self.before.map(Request::Page)
        } else if near_end {
            self.after.map(Request::Page)
        } else {
            None
        }
    }

    pub(super) fn prefetch(&self, root: super::Id, cx: &Context<CommentsView>) -> Canvas<()> {
        let owner = cx.weak_entity();
        let bar = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if bounds.intersects(&window.content_mask().bounds)
                    && let Some(request) = bar.near_edge()
                {
                    window.on_next_frame(move |_, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            if view
                                .inline_thread()
                                .is_some_and(|thread| Rc::ptr_eq(&thread.scroll.seek, &bar.scroll.seek))
                            {
                                view.prefetch_replies(root, request, cx);
                            }
                        });
                    });
                }
            },
        )
    }
}

impl gpui_kit::component::scroll::ScrollbarHandle for ReplyScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn content_size(&self) -> gpui_kit::Size<Pixels> {
        if self.measured() {
            return self.list.content_size();
        }
        let size = self.viewport_bounds().size;
        gpui_kit::size(size.width, size.height + self.max_offset())
    }

    fn offset(&self) -> Point<Pixels> {
        if self.measured() {
            return self.list.offset();
        }
        let y = self.scroll.drag.get().unwrap_or_else(|| {
            if let Some(index) = self.scroll.seek.get().or(self.scroll.requested.get()) {
                return (self.row_height * index as f32).min(self.max_offset());
            }
            let top = self.list.logical_scroll_top();
            let height = self
                .list
                .bounds_for_item(top.item_ix)
                .map_or(self.row_height, |b| b.size.height);
            let fraction = f32::from(top.offset_in_item) / f32::from(height).max(1.);
            let y = self.row_height * ((self.start + top.item_ix) as f32 + fraction);
            if self.after.is_none() && self.list.is_scrolled_to_end() == Some(true) {
                self.max_offset()
            } else {
                y.clamp(px(0.), self.max_offset())
            }
        });
        gpui_kit::point(px(0.), -y)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        if self.measured() {
            self.list.set_offset(offset);
            return;
        }
        let y = (-offset.y).clamp(px(0.), self.max_offset());
        if self.scroll.drag.get().is_some() {
            self.scroll.drag.set(Some(y));
        }
        let pos = f32::from(y) / f32::from(self.row_height);
        let bottom = y == self.max_offset();
        let index = if bottom {
            self.total.saturating_sub(1)
        } else {
            pos as usize
        };
        self.scroll.backwards.set(bottom);
        let local = index.checked_sub(self.start).filter(|ix| *ix < self.list.item_count());
        if let Some(item_ix) = local {
            self.scroll.seek.set(None);
            if bottom {
                self.list.scroll_to_end();
                return;
            }
            let height = self
                .list
                .bounds_for_item(item_ix)
                .map_or(self.row_height, |b| b.size.height);
            self.list
                .scroll_to(ListOffset { item_ix, offset_in_item: height * pos.fract() });
        } else {
            self.scroll.seek.set(Some(index));
        }
    }

    fn start_drag(&self) {
        if self.measured() {
            self.list.start_drag();
            return;
        }
        self.scroll.drag.set(Some(-self.offset().y));
    }

    fn end_drag(&self) {
        self.list.end_drag();
        self.scroll.drag.set(None);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{ListAlignment, Render, TestAppContext, TestDispatcher, div, list, point, px, size};

    use super::*;

    #[test]
    fn selected_reply_centers_in_the_outer_viewport_after_inner_list_layout() {
        struct NestedReplies {
            target: Target,
            replies: ListState,
            card: Rc<Cell<Option<Bounds<Pixels>>>>,
        }

        impl Render for NestedReplies {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let card = self.card.clone();
                let replies = self.replies.clone();
                let content = move || {
                    let card = card.clone();
                    div()
                        .w_full()
                        .pt(px(600.))
                        .pb(px(600.))
                        .child(
                            list(replies.clone(), move |index, _, _| {
                                let card = card.clone();
                                div()
                                    .id(("reply", index))
                                    .w_full()
                                    .h(px(60.))
                                    .when(index == 32, |item| {
                                        item.on_prepaint(move |bounds, _, _| card.set(Some(bounds)))
                                    })
                                    .into_any_element()
                            })
                            .w_full()
                            .h(px(180.)),
                        )
                        .into_any_element()
                };
                match &self.target {
                    Target::Area(handle) => div()
                        .id("outer")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(handle)
                        .child(content())
                        .into_any_element(),
                    Target::List(state) => list(state.clone(), move |_, _, _| content())
                        .size_full()
                        .into_any_element(),
                }
            }
        }

        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        let cx = cx.add_empty_window();
        for target in [
            Target::Area(ScrollHandle::new()),
            Target::List(ListState::new(1, ListAlignment::Top, px(160.))),
        ] {
            let replies = ListState::new(50, ListAlignment::Top, px(100.));
            replies.scroll_to(ListOffset { item_ix: 32, offset_in_item: px(0.) });
            let card = Rc::new(Cell::new(None));
            let view = cx.update(|_, cx| {
                cx.new(|_| NestedReplies {
                    target: target.clone(),
                    replies,
                    card: card.clone(),
                })
            });
            let draw = |cx: &mut gpui_kit::VisualTestContext| {
                cx.draw(point(px(0.), px(0.)), size(px(480.), px(400.)), |_, _| {
                    view.clone().into_any_element()
                });
                card.take().unwrap()
            };
            let bounds = draw(cx);
            assert!(bounds.top() > target.bounds().bottom());
            target.center_card(bounds);
            let visible = draw(cx);
            assert_eq!(visible.top(), target.bounds().top() + px(170.));
        }
    }

    #[test]
    fn inline_reply_panel_tracks_the_viewport_of_its_parent_list() {
        struct ReplyPanelList {
            list: ListState,
            scroll: Rc<ScrollBinding>,
            panel_height: Rc<Cell<Pixels>>,
        }

        impl Render for ReplyPanelList {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let scroll = self.scroll.clone();
                let panel_height = self.panel_height.clone();
                list(self.list.clone(), move |_, window, _| {
                    let (height, measurement) = scroll.thread_viewport(window);
                    panel_height.set(height);
                    div()
                        .relative()
                        .w_full()
                        .h(height)
                        .child(measurement.absolute().inset_0())
                        .into_any_element()
                })
                .size_full()
            }
        }

        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        let cx = cx.add_empty_window();
        let list = ListState::new(1, ListAlignment::Top, px(160.));
        let scroll = Rc::new(ScrollBinding::new(Target::List(list.clone())));
        let panel_height = Rc::new(Cell::new(Pixels::ZERO));
        let view = cx.update(|_, cx| {
            cx.new(|_| ReplyPanelList { list, scroll, panel_height: panel_height.clone() })
        });

        for (viewport, expected) in [(px(200.), px(110.)), (px(400.), px(220.))] {
            for _ in 0..2 {
                cx.draw(point(px(0.), px(0.)), size(px(500.), viewport), |_, _| {
                    view.clone().into_any_element()
                });
            }
            assert_eq!(panel_height.get(), expected);
        }
    }

    #[test]
    fn reply_scroll_uses_global_progress_across_eviction_and_seeks_once_on_release() {
        use gpui_kit::component::scroll::ScrollbarHandle;
        use super::super::thread::Request;
        use std::num::NonZeroU32;
        let list = ListState::new(40, ListAlignment::Top, px(320.));
        let mut bar = ReplyScrollbar {
            list: list.clone(),
            scroll: ReplyScroll::default(),
            start: 0,
            total: 213,
            row_height: px(90.),
            before: None,
            after: NonZeroU32::new(3),
        };
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        let cx = cx.add_empty_window();
        struct VariableReplies(ListState);
        impl Render for VariableReplies {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_kit::list(self.0.clone(), |index, _, _| {
                    div()
                        .w_full()
                        .h(px(if index % 2 == 0 { 72. } else { 108. }))
                        .into_any_element()
                })
                .size_full()
            }
        }
        let view = cx.update(|_, cx| cx.new(|_| VariableReplies(list.clone())));
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.draw(point(px(0.), px(0.)), size(px(480.), px(400.)), |_, _| {
                view.clone().into_any_element()
            });
        };
        list.scroll_to(ListOffset { item_ix: 32, offset_in_item: px(24.) });
        draw(cx);
        assert_eq!(bar.near_edge(), Some(Request::Page(NonZeroU32::new(3).unwrap())));
        let size = bar.content_size();
        let offset = bar.offset();
        list.splice(40..40, 20);
        list.splice(0..20, 0);
        bar.start = 20;
        bar.before = NonZeroU32::new(1);
        bar.after = NonZeroU32::new(4);
        draw(cx);
        assert_eq!(bar.content_size(), size);
        assert_eq!(bar.offset(), offset);
        assert_eq!(bar.near_edge(), None);
        bar.start_drag();
        bar.set_offset(point(px(0.), px(-9000.)));
        bar.set_offset(point(px(0.), px(-10800.)));
        assert_eq!(bar.near_edge(), None);
        bar.end_drag();
        assert_eq!(bar.near_edge(), Some(Request::Seek(120)));
        assert_eq!(bar.near_edge(), None);
    }

    #[test]
    fn returning_from_a_thread_restores_the_dynamic_row_and_local_offset() {
        let list = ListState::new(80, ListAlignment::Top, px(160.));
        let target = Target::List(list.clone());
        let original = ListOffset { item_ix: 31, offset_in_item: px(245.) };
        list.scroll_to(original);
        let saved = target.position();
        list.scroll_to(ListOffset { item_ix: 31, offset_in_item: px(740.) });
        target.restore(saved);
        assert_eq!(list.logical_scroll_top(), original);
    }
}
