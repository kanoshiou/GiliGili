mod keyboard;

use std::{cell::Cell, ops::Range, rc::Rc};

pub use keyboard::GridSelection;
use keyboard::KeyboardRows;

use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, ScrollHandle, Style, Window, div, point,
    prelude::*, px, relative, rgb, size,
};

use super::{
    Palette,
    image_cache::ImageCache,
    image_policy::{Visibility, grid_motion},
};
use ui_core::preferences::Settings;

const CARD_GAP: f32 = 16.;

#[derive(Clone, Copy, PartialEq)]
pub struct CardGrid {
    pub columns: u16,
    pub gap: f32,
    pub width: f32,
}

impl CardGrid {
    pub fn browse(width: f32, settings: &Settings) -> Self {
        GridFit::new(settings.home_card_width, settings).layout(width, None)
    }

    pub fn pgc(width: f32, settings: &Settings) -> Self {
        GridFit::new(170, settings).layout(width, None)
    }

    pub fn list(width: f32, settings: &Settings) -> Self {
        GridFit::new(settings.list_card_width, settings).layout(width, None)
    }

    pub fn media_rail(width: f32, settings: &Settings) -> Self {
        let minimum = settings.home_card_width.saturating_mul(4) / 5;
        let grid = GridFit::new(minimum, settings).layout(width, None);
        Self::fit(width, grid.gap, grid.columns.min(7))
    }

    pub fn library(width: f32, settings: &Settings) -> Self {
        let grid = Self::browse(width, settings);
        Self::fit(width, grid.gap, grid.columns.min(5))
    }

    pub fn fit(width: f32, gap: f32, columns: u16) -> Self {
        let columns = columns.max(1);
        Self {
            columns,
            gap,
            width: ((width - gap * f32::from(columns - 1)) / f32::from(columns)).max(1.),
        }
    }

    pub fn container(self) -> Div {
        div().grid().grid_cols(self.columns).w_full().gap_x(px(self.gap))
    }

    pub fn visible_rows(
        self,
        count: usize,
        row_height: Pixels,
        scale: f32,
        window: &Window,
        build: impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> VirtualGrid<impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static> {
        let gap = window.pixel_snap(px(24. * scale));
        self.uniform_rows(count, row_height, gap, build)
    }

    pub fn uniform_rows<F>(self, count: usize, height: Pixels, gap: Pixels, build: F) -> VirtualGrid<F>
    where
        F: Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    {
        VirtualGrid {
            grid: self,
            count,
            rows: GridRows::Uniform {
                count: count.div_ceil(usize::from(self.columns)),
                height,
                stride: height + gap,
            },
            build,
            keyboard: None,
            overscan: 0,
        }
    }

    pub fn items<
        V: 'static,
        F: Fn(&mut V, usize, &gpui_kit::Context<V>) -> Option<AnyElement> + 'static,
    >(
        self,
        count: usize,
        height: Pixels,
        cx: &gpui_kit::Context<V>,
        item: F,
    ) -> impl IntoElement + use<V, F> {
        self.items_with_row_gap(count, height, px(self.gap), cx, item)
    }

    pub fn items_with_row_gap<
        V: 'static,
        F: Fn(&mut V, usize, &gpui_kit::Context<V>) -> Option<AnyElement> + 'static,
    >(
        self,
        count: usize,
        height: Pixels,
        row_gap: Pixels,
        cx: &gpui_kit::Context<V>,
        item: F,
    ) -> impl IntoElement + use<V, F> {
        let owner = cx.weak_entity();
        self.uniform_rows(count, height, row_gap, move |rows, _, cx| {
            if rows.is_empty() {
                return Vec::new();
            }
            owner
                .update(cx, |view, cx| {
                    rows.render(|index| {
                        item(view, index, cx).unwrap_or_else(|| div().into_any_element())
                    })
                })
                .unwrap_or_default()
        })
        .with_adjacent_rows()
    }

    pub fn horizontal_items<V: 'static>(
        self,
        count: usize,
        height: Pixels,
        cx: &gpui_kit::Context<V>,
        item: impl Fn(&V, usize, &gpui_kit::Context<V>) -> Option<AnyElement> + 'static,
    ) -> Div {
        let owner = cx.weak_entity();
        let stride = self.width + self.gap;
        let width = (stride * count as f32 - self.gap).max(0.);
        let row = self.uniform_rows(usize::from(count > 0), height, px(0.), move |rows, window, cx| {
            if rows.is_empty() {
                return Vec::new();
            }
            let left = f32::from(rows.viewport.left() - rows.bounds.left()).max(0.);
            let right = f32::from(rows.viewport.right() - rows.bounds.left());
            let motion = ImageCache::motion(window, cx);
            let width = f32::from(rows.viewport.size.width);
            let (before, after) = if motion.horizontal {
                (motion.band(false), motion.band(true))
            } else {
                (0., 0.5)
            };
            let start = (((left - before * width) / stride).floor() as usize)
                .saturating_sub(usize::from(!motion.horizontal));
            let end = (((right + after * width) / stride).ceil() as usize).min(count);
            owner
                .update(cx, |view, cx| {
                    let row = div()
                        .flex()
                        .h(height)
                        .w_full()
                        .gap_x(px(self.gap))
                        .pl(px(start as f32 * stride))
                        .children((start..end).map(|index| {
                            item(view, index, cx).unwrap_or_else(|| {
                                div().w(px(self.width)).flex_none().into_any_element()
                            })
                        }));
                    vec![row.into_any_element()]
                })
                .unwrap_or_default()
        });
        div().w(px(width)).flex_none().child(row)
    }

    pub fn visible_rows_with_heights(
        self,
        count: usize,
        heights: impl Iterator<Item = Pixels>,
        scale: f32,
        window: &Window,
        build: impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> VirtualGrid<impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static> {
        self.visible_rows_with_row_gap(count, heights, window.pixel_snap(px(24. * scale)), build)
    }

    pub fn visible_rows_with_row_gap(
        self,
        count: usize,
        heights: impl Iterator<Item = Pixels>,
        gap: Pixels,
        build: impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> VirtualGrid<impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static> {
        let mut offset = px(0.);
        VirtualGrid {
            grid: self,
            count,
            rows: heights
                .map(|height| {
                    let row = GridRow { offset, height };
                    offset += height + gap;
                    row
                })
                .collect(),
            build,
            keyboard: None,
            overscan: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct GridFit {
    minimum: u16,
    scale: f32,
}

const BROWSE_COLUMN_HYSTERESIS: f32 = 28.;

impl GridFit {
    fn new(minimum: u16, settings: &Settings) -> Self {
        Self { minimum, scale: settings.scale() }
    }

    fn layout(self, width: f32, previous: Option<u16>) -> CardGrid {
        let gap = CARD_GAP * self.scale;
        let stride = f32::from(self.minimum) * self.scale + gap;
        let columns = ((width + gap) / stride).floor().clamp(1., f32::from(u16::MAX)) as u16;
        let columns = if previous.is_some_and(|count| count > columns)
            && width > f32::from(columns + 1) * stride - gap - BROWSE_COLUMN_HYSTERESIS * self.scale
        {
            columns + 1
        } else {
            columns
        };
        CardGrid::fit(width, gap, columns)
    }
}

#[derive(Default)]
pub struct BrowseColumns(Option<(GridFit, u16)>);

impl BrowseColumns {
    pub fn count(&self) -> usize {
        self.0.map_or(1, |(_, columns)| usize::from(columns))
    }

    pub fn layout(&mut self, width: f32, settings: &Settings) -> CardGrid {
        let fit = GridFit::new(settings.home_card_width, settings);
        let previous = self.0.filter(|(last, _)| *last == fit).map(|(_, columns)| columns);
        let grid = fit.layout(width, previous);
        self.0 = Some((fit, grid.columns));
        grid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_grid_and_variable_list_build_only_near_the_viewport() {
        use gpui_kit::{
            Context, ListAlignment, ListState, ListOffset, TestAppContext, TestDispatcher,
            component::Root,
        };
        struct View {
            scroll: ScrollHandle,
            state: ListState,
            cards: Vec<usize>,
            rows: RefCell<Vec<usize>>,
        }
        use std::cell::RefCell;
        impl Render for View {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let grid = CardGrid::fit(300., 0., 3);
                let cards = grid.items(10000, px(30.), cx, |view, index, _| {
                    view.cards.push(index);
                    Some(div().into_any_element())
                });
                let rows = crate::ui::virtual_list("variable", &self.state, cx, |view, index, _| {
                    view.rows.borrow_mut().push(index);
                    Some(div().h(px(if index % 2 == 0 { 25. } else { 35. })).into_any_element())
                });
                div()
                    .w(px(300.))
                    .h(px(240.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("grid")
                            .h(px(120.))
                            .flex_none()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(cards),
                    )
                    .child(rows)
            }
        }
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let mut entity = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let view = cx.new(|_| View {
                scroll: ScrollHandle::new(),
                state: ListState::new(10000, ListAlignment::Top, px(90.)),
                cards: Vec::new(),
                rows: RefCell::default(),
            });
            entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let entity = entity.unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            entity.update(cx, |view, cx| {
                assert!(view.cards.contains(&0));
                assert!(view.cards.iter().all(|&index| index < 24));
                assert!(view.rows.borrow().contains(&0));
                assert!(view.rows.borrow().iter().all(|&index| index < 24));
                view.cards.clear();
                view.rows.get_mut().clear();
                view.scroll.set_offset(point(px(0.), px(-60000.)));
                view.state
                    .scroll_to(ListOffset { item_ix: 8000, offset_in_item: px(0.) });
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = entity.read(cx);
            assert!(view.cards.contains(&6000));
            assert!(view.cards.iter().all(|index| (5997..6021).contains(index)));
            assert!(view.rows.borrow().contains(&8000));
            assert!(view.rows.borrow().iter().all(|index| (7980..8020).contains(index)));
        });
    }

    #[test]
    fn adjacent_rows_prefetch_covers_without_building_offscreen_cards() {
        use gpui_kit::{Context, TestAppContext, TestDispatcher, component::Root};
        use std::cell::RefCell;

        #[derive(Default)]
        struct View {
            scroll: ScrollHandle,
            built: RefCell<Vec<usize>>,
            nearby: RefCell<Vec<usize>>,
        }

        impl Render for View {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let grid = CardGrid::fit(300., 0., 3);
                let owner = cx.entity();
                let cards = grid.uniform_rows(14, px(60.), px(0.), move |rows, window, cx| {
                    let nearby = RefCell::new(Vec::new());
                    rows.preload_covers(
                        px(50.),
                        super::super::reveal::CoverStyle::Feed(size(px(100.), px(50.))),
                        |i| {
                            nearby.borrow_mut().push(i);
                            None
                        },
                        window,
                        cx,
                    );
                    let view = owner.read(cx);
                    view.nearby.replace(nearby.into_inner());
                    view.built.borrow_mut().clear();
                    rows.render(|index| {
                        view.built.borrow_mut().push(index);
                        div().into_any_element()
                    })
                });
                div()
                    .id("grid")
                    .w(px(300.))
                    .h(px(120.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(cards)
            }
        }
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let mut entity = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let view = cx.new(|_| View::default());
            entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let entity = entity.unwrap();
        for (offset, built, nearby) in [
            (0., 0..6, vec![6, 7, 8]),
            (-120., 6..12, vec![3, 4, 5, 12, 13]),
            (-180., 9..14, vec![6, 7, 8]),
        ] {
            cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    view.scroll.set_offset(point(px(0.), px(offset)));
                    cx.notify();
                })
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let view = entity.read(cx);
                assert_eq!(*view.built.borrow(), built.collect::<Vec<_>>());
                assert_eq!(*view.nearby.borrow(), nearby);
            });
        }
    }

    #[test]
    fn visible_covers_exclude_prefetch_rows_and_rows_showing_only_titles() {
        let layout = [0., 140., 300., 440.].map(|y| GridRow { offset: px(y), height: px(130.) });
        let mut rows = VisibleRows {
            grid: CardGrid::fit(640., 16., 3),
            count: 11,
            layout: &GridRows::Variable(layout.into()),
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(640.), px(570.))),
            viewport: Bounds::new(point(px(0.), px(90.)), size(px(640.), px(240.))),
            rows: 0..4,
        };
        assert_eq!(rows.visible_cover_range(px(80.)), 3..9);
        rows.viewport.origin.y = px(250.);
        assert_eq!(rows.visible_cover_range(px(80.)), 6..11);
        rows.viewport.size.height = px(20.);
        assert!(rows.visible_cover_range(px(80.)).is_empty());
    }

    #[test]
    fn browse_columns_have_separate_grow_and_shrink_breakpoints() {
        let settings = Settings::default();
        let mut columns = BrowseColumns::default();
        for (width, expected) in [
            (975., 3),
            (976., 4),
            (975., 4),
            (949., 4),
            (948., 3),
            (975., 3),
            (976., 4),
            (720., 3),
            (700., 2),
            (1224., 5),
        ] {
            assert_eq!(columns.layout(width, &settings).columns, expected, "width {width}");
        }
        let grid = columns.layout(950., &settings);
        assert_eq!((grid.columns, grid.width), (4, 225.5));
        assert_eq!(CardGrid::browse(950., &settings).columns, 3);
    }

    #[test]
    fn density_reflows_browsing_and_search_together() {
        use ui_core::preferences::CardDensity;

        let mut settings = Settings::default();
        let mut columns = BrowseColumns::default();
        for (density, browse, search) in [
            (CardDensity::Compact, 6, 5),
            (CardDensity::Standard, 5, 4),
            (CardDensity::Spacious, 4, 3),
        ] {
            settings.set_card_density(density);
            assert_eq!(columns.layout(1280., &settings).columns, browse);
            assert_eq!(CardGrid::list(1280., &settings).columns, search);
            assert_eq!(CardGrid::list(240., &settings).columns, 1);
        }
    }

    #[test]
    fn browse_columns_reset_when_fit_settings_change() {
        let mut settings = Settings::default();
        let mut columns = BrowseColumns::default();
        assert_eq!(columns.layout(976., &settings).columns, 4);
        settings.home_card_width += 1;
        assert_eq!(columns.layout(976., &settings).columns, 3);
        settings.home_card_width -= 1;
        assert_eq!(columns.layout(976., &settings).columns, 4);
        settings.scale = 150;
        assert_eq!(columns.layout(1450., &settings).columns, 3);
        assert_eq!(columns.layout(1464., &settings).columns, 4);
        assert_eq!(columns.layout(1423., &settings).columns, 4);
        assert_eq!(columns.layout(1422., &settings).columns, 3);
        assert_eq!(columns.layout(1464., &settings).columns, 4);
        assert_eq!(columns.layout(320., &settings).columns, 1);
        assert_eq!(columns.layout(1464., &settings).columns, 4);
    }
}

#[derive(Clone, Copy)]
pub struct BrowseCardLayout {
    pub cover: Pixels,
    pub gap: Pixels,
    pub metadata_gap: Pixels,
    pub title: Pixels,
    pub metadata: Pixels,
}

impl BrowseCardLayout {
    pub fn new(cover_height: f32, scale: f32, window: &Window) -> Self {
        let gap = window.pixel_snap(px(6. * scale));
        Self {
            cover: window.pixel_snap(px(cover_height)),
            gap,
            metadata_gap: gap,
            title: window.pixel_snap(px(44. * scale)),
            metadata: window.pixel_snap(px(18. * scale)),
        }
    }

    pub fn compact_poster(cover_height: f32, scale: f32, window: &Window) -> Self {
        Self {
            cover: window.pixel_snap(px(cover_height)),
            gap: window.pixel_snap(px(8. * scale)),
            metadata_gap: window.pixel_snap(px(4. * scale)),
            title: window.pixel_snap(px(20. * scale)),
            metadata: window.pixel_snap(px(18. * scale)),
        }
    }

    pub fn height(self) -> Pixels {
        self.cover + self.gap + self.title + self.metadata_gap + self.metadata
    }
}

#[derive(Clone, Copy)]
struct GridRow {
    offset: Pixels,
    height: Pixels,
}

#[derive(Clone)]
enum GridRows {
    Uniform { count: usize, height: Pixels, stride: Pixels },
    Variable(Rc<[GridRow]>),
}

impl FromIterator<GridRow> for GridRows {
    fn from_iter<T: IntoIterator<Item = GridRow>>(rows: T) -> Self {
        Self::Variable(rows.into_iter().collect())
    }
}

impl GridRows {
    fn len(&self) -> usize {
        match self {
            Self::Uniform { count, .. } => *count,
            Self::Variable(rows) => rows.len(),
        }
    }

    fn row(&self, index: usize) -> GridRow {
        match self {
            Self::Uniform { height, stride, .. } => {
                GridRow { offset: *stride * index as f32, height: *height }
            }
            Self::Variable(rows) => rows[index],
        }
    }

    fn partition_point(&self, test: impl Fn(GridRow) -> bool) -> usize {
        let mut range = 0..self.len();
        while !range.is_empty() {
            let mid = range.start + range.len() / 2;
            if test(self.row(mid)) {
                range.start = mid + 1;
            } else {
                range.end = mid;
            }
        }
        range.start
    }
}

pub struct VisibleRows<'a> {
    grid: CardGrid,
    count: usize,
    layout: &'a GridRows,
    bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    rows: Range<usize>,
}

impl VisibleRows<'_> {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn card_range(&self) -> Range<usize> {
        let columns = usize::from(self.grid.columns);
        self.rows.start * columns..(self.rows.end * columns).min(self.count)
    }

    fn origin(&self, row: usize) -> Point<Pixels> {
        self.bounds.origin + point(px(0.), self.layout.row(row).offset)
    }

    pub fn cover_visible(&self, row: usize, height: Pixels) -> bool {
        Bounds::new(self.origin(row), size(self.bounds.size.width, height)).intersects(&self.viewport)
    }

    pub fn preload_covers<'a>(
        &self,
        height: Pixels,
        style: super::reveal::CoverStyle,
        url: impl Fn(usize) -> Option<&'a String>,
        window: &Window,
        cx: &mut App,
    ) {
        if self.rows.is_empty() {
            return;
        }
        let columns = usize::from(self.grid.columns);
        let motion = ImageCache::motion(window, cx);
        let top =
            self.viewport.top() - self.bounds.top() - self.viewport.size.height * motion.band(false);
        let bottom =
            self.viewport.bottom() - self.bounds.top() + self.viewport.size.height * motion.band(true);
        let first = self.layout.partition_point(|row| row.offset + height <= top);
        let end = self.layout.partition_point(|row| row.offset < bottom);
        for row in (first..self.rows.start).chain(self.rows.end..end) {
            let bounds = Bounds::new(self.origin(row), size(px(self.grid.width), height));
            if let Visibility::Nearby(distance) = Visibility::for_window(bounds, window, cx) {
                let start = row * columns;
                for source in (start..self.count.min(start + columns)).filter_map(&url) {
                    style.preload(source, distance, window, cx);
                }
            }
        }
    }

    pub fn cover_viewport(&self, height: Pixels, scroll: &ScrollHandle) -> super::reveal::CoverViewport {
        super::reveal::CoverViewport {
            positions: self.visible_cover_range(height),
            columns: usize::from(self.grid.columns),
            offset: scroll.offset().y,
        }
    }

    fn visible_cover_range(&self, height: Pixels) -> Range<usize> {
        let mut rows = self.rows.clone().filter(|&row| self.cover_visible(row, height));
        let Some(first) = rows.next() else {
            return 0..0;
        };
        let last = rows.next_back().unwrap_or(first);
        let columns = usize::from(self.grid.columns);
        first * columns..((last + 1) * columns).min(self.count)
    }

    pub fn render(&self, mut card: impl FnMut(usize) -> AnyElement) -> Vec<AnyElement> {
        self.render_with_height(|index, _| card(index))
    }

    pub fn render_with_height(
        &self,
        mut card: impl FnMut(usize, Pixels) -> AnyElement,
    ) -> Vec<AnyElement> {
        self.render_rows(|indices, height, row| row.children(indices.map(|index| card(index, height))))
    }

    pub fn render_rows(
        &self,
        mut cards: impl FnMut(Range<usize>, Pixels, Div) -> Div,
    ) -> Vec<AnyElement> {
        let columns = usize::from(self.grid.columns);
        self.rows
            .clone()
            .map(|row| {
                let first = row * columns;
                let height = self.layout.row(row).height;
                cards(
                    first..self.count.min(first + columns),
                    height,
                    self.grid.container().h(height),
                )
                .into_any_element()
            })
            .collect()
    }
}

pub struct VirtualGrid<F> {
    grid: CardGrid,
    count: usize,
    rows: GridRows,
    build: F,
    keyboard: Option<KeyboardRows>,
    overscan: usize,
}

impl<F> VirtualGrid<F> {
    pub fn with_adjacent_rows(mut self) -> Self {
        self.overscan = 1;
        self
    }

    pub fn keyboard<K: Clone + Eq>(
        mut self,
        first: usize,
        scroll: &ScrollHandle,
        selection: &mut GridSelection<K>,
    ) -> Self {
        let layout = KeyboardRows {
            first,
            count: self.count,
            columns: usize::from(self.grid.columns),
            rows: self.rows.clone(),
            bounds: Rc::new(Cell::new(None)),
            scroll: scroll.clone(),
        };
        selection.track(layout.clone());
        self.keyboard = Some(layout);
        self
    }
}

impl<F> Element for VirtualGrid<F>
where
    F: Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
{
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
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
        let height = self.rows.len().checked_sub(1).map_or(px(0.), |index| {
            let row = self.rows.row(index);
            row.offset + row.height
        });
        let style = Style {
            size: size(relative(1.).into(), height.into()),
            flex_shrink: 0.,
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        if let Some(layout) = &self.keyboard {
            let mut origin = bounds.origin;
            origin.y -= layout.scroll.offset().y;
            layout.bounds.set(Some(Bounds::new(origin, bounds.size)));
        }
        let viewport = window.content_mask().bounds;
        let visible = bounds.intersect(&viewport);
        let rows = if visible.size.width > px(0.) && visible.size.height > px(0.) {
            let top = visible.top() - bounds.top();
            let bottom = visible.bottom() - bounds.top();
            let first = self.rows.partition_point(|row| row.offset + row.height <= top);
            let end = self.rows.partition_point(|row| row.offset < bottom);
            let first = first.saturating_sub(self.overscan);
            let end = (end + self.overscan).min(self.rows.len());
            first..end
        } else {
            0..0
        };
        let visible = VisibleRows {
            grid: self.grid,
            count: self.count,
            layout: &self.rows,
            bounds,
            viewport,
            rows,
        };
        let previous = if !visible.is_empty() && cx.has_global::<ImageCache>() {
            let first = self.keyboard.as_ref().map_or(0, |layout| layout.first);
            let motion = grid_motion(first, bounds, viewport, window);
            Some(ImageCache::set_motion(motion, window, cx))
        } else {
            None
        };
        let mut elements = (self.build)(&visible, window, cx);
        for (row, element) in visible.rows.clone().zip(&mut elements) {
            let available = size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(self.rows.row(row).height),
            );
            element.prepaint_as_root(visible.origin(row), available, window, cx);
        }
        if let Some(previous) = previous {
            ImageCache::set_motion(previous, window, cx);
        }
        elements
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        rows: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in rows {
            row.paint(window, cx);
        }
    }
}

pub fn adjacent_category<T: Copy + Eq>(categories: &[T], active: T, next: bool) -> Option<T> {
    let index = categories.iter().position(|category| *category == active)?;
    let target = if next { index + 1 } else { index.checked_sub(1)? };
    categories.get(target).copied()
}

pub fn selection_outline(palette: Palette) -> Div {
    div()
        .absolute()
        .inset_0()
        .border_2()
        .border_color(rgb(palette.accent))
        .rounded(px(4.))
}
