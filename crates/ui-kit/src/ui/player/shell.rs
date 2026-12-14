use gpui_kit::{
    App, Context, Div, Pixels, Window,
    assets::IconName,
    component::{ActiveTheme, Icon},
    div,
    prelude::*,
    px, relative, rgb,
};

use ui_core::preferences::media::PlayerSidebarWidth;

use crate::ui::{
    Palette,
    page::PAGE_INSET,
    split::{HandleEdge, horizontal_split_handle},
    theme::player as color,
};

const SIDEBAR_MIN: f32 = 240.;
const SIDEBAR_MAX: f32 = 480.;
const SIDEBAR_DEFAULT_MAX: f32 = 320.;
const SIDEBAR_DEFAULT_SHARE: f32 = 0.28;
const THEATER_MIN_STAGE_WIDTH: f32 = 720.;

#[derive(Clone, Copy)]
pub struct PlaybackShell {
    scale: f32,
}

#[derive(Clone, Copy)]
pub enum InlineSidebar {
    Video,
    Live,
}

impl InlineSidebar {
    fn stage_minimum(self) -> f32 {
        match self {
            Self::Video => 600.,
            Self::Live => 440.,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ColumnWidths {
    pub main: f32,
    pub sidebar: Option<f32>,
}

impl PlaybackShell {
    pub fn new(scale: f32) -> Self {
        Self { scale }
    }

    pub fn scale(self) -> f32 {
        self.scale
    }

    pub fn inset(self) -> f32 {
        PAGE_INSET * self.scale
    }

    pub fn column_widths(
        self,
        available: f32,
        sidebar: Option<InlineSidebar>,
        requested: Option<f32>,
    ) -> ColumnWidths {
        let width = (available - 2. * self.inset()).max(1.);
        let maximum = sidebar.map(|sidebar| self.sidebar_limit(available, sidebar));
        if let Some(maximum) = maximum.filter(|&max| max >= SIDEBAR_MIN) {
            let sidebar = requested
                .unwrap_or_else(|| {
                    (width / self.scale * SIDEBAR_DEFAULT_SHARE).clamp(SIDEBAR_MIN, SIDEBAR_DEFAULT_MAX)
                })
                .clamp(SIDEBAR_MIN, maximum)
                * self.scale;
            ColumnWidths {
                main: width - self.inset() - sidebar,
                sidebar: Some(sidebar),
            }
        } else {
            ColumnWidths { main: width, sidebar: None }
        }
    }

    pub fn fitted_column_widths(
        self,
        available: f32,
        sidebar: Option<InlineSidebar>,
        requested: Option<f32>,
        main_limit: f32,
    ) -> ColumnWidths {
        let mut columns = self.column_widths(available, sidebar, requested);
        if let Some((sidebar, width)) = sidebar.zip(columns.sidebar.as_mut()) {
            if requested.is_none() && columns.main > main_limit {
                let maximum = self.sidebar_limit(available, sidebar) * self.scale;
                let growth = (columns.main - main_limit).min(maximum - *width);
                *width += growth;
                columns.main -= growth;
            }
        } else {
            columns.main = columns.main.min(main_limit);
        }
        columns
    }

    pub fn resized_sidebar(
        self,
        available: f32,
        sidebar: InlineSidebar,
        width: Option<f32>,
    ) -> Option<f32> {
        let maximum = self.sidebar_limit(available, sidebar).max(SIDEBAR_MIN);
        width.map(|width| (width / self.scale).clamp(SIDEBAR_MIN, maximum))
    }

    fn sidebar_limit(self, available: f32, sidebar: InlineSidebar) -> f32 {
        (available / self.scale - 3. * PAGE_INSET - sidebar.stage_minimum()).min(SIDEBAR_MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TheaterDrawerMode {
    Push,
    Overlay,
}

pub enum ExpandedSurface {
    Canvas,
    Page,
}

#[derive(Clone, Copy)]
pub struct ExpandedSidebar {
    pub width: f32,
    pub visible_width: f32,
    mode: TheaterDrawerMode,
}

impl ExpandedSidebar {
    pub fn new(viewport: f32, width: f32, reveal: f32, theater: bool) -> Self {
        let mode = if theater && viewport >= THEATER_MIN_STAGE_WIDTH + PlayerSidebarWidth::MAX as f32 {
            TheaterDrawerMode::Push
        } else {
            TheaterDrawerMode::Overlay
        };
        Self { width, visible_width: width * reveal, mode }
    }

    pub fn pushes_stage(self) -> bool {
        self.mode == TheaterDrawerMode::Push
    }

    pub fn stage_width(viewport: f32, drawer: Option<Self>) -> f32 {
        let reserved = drawer
            .filter(|drawer| drawer.pushes_stage())
            .map_or(0., |drawer| drawer.visible_width);
        (viewport - reserved).max(1.)
    }

    pub fn overlay_width(self) -> f32 {
        match self.mode {
            TheaterDrawerMode::Push => 0.,
            TheaterDrawerMode::Overlay => self.visible_width,
        }
    }

    pub(super) fn right_offset(self) -> f32 {
        self.visible_width - self.width
    }
}

impl PlaybackShell {
    pub fn stacked_sections() -> Div {
        div().flex().flex_col().gap_3()
    }

    pub fn columns<E: Styled + ParentElement>(
        self,
        row: E,
        main: impl IntoElement,
        sidebar: Option<Div>,
    ) -> E {
        row.flex().gap(px(self.inset())).child(main).children(sidebar)
    }

    pub fn split_sidebar<V: 'static>(
        column: Div,
        id: &'static str,
        width: f32,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<V>,
        resize: impl Fn(&mut V, &Option<Pixels>, &mut Window, &mut Context<V>) + 'static,
    ) -> Div {
        column
            .relative()
            .w(px(width))
            .min_w_0()
            .min_h_0()
            .flex_none()
            .pl_3()
            .child(horizontal_split_handle(
                id,
                px(width),
                HandleEdge::Leading,
                palette,
                window,
                cx,
                resize,
            ))
    }

    pub fn expanded<E: Styled + ParentElement>(
        root: E,
        surface: ExpandedSurface,
        stage: impl IntoElement,
        drawer: Option<impl IntoElement>,
    ) -> E {
        let root = match surface {
            ExpandedSurface::Canvas => root.bg(rgb(color::CANVAS)),
            ExpandedSurface::Page => root,
        };
        root.relative().overflow_hidden().child(stage).children(drawer)
    }
}

pub fn footer_section() -> Div {
    div().flex().flex_col().gap_1()
}

pub fn loading_row(leading: Div, widths: [f32; 2], cx: &App) -> Div {
    let fill = cx.theme().skeleton;
    div()
        .flex()
        .min_w_0()
        .gap_3()
        .child(leading.flex_none().bg(fill))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_3()
                .children(widths.map(|width| div().w(relative(width)).h_3().rounded_sm().bg(fill))),
        )
}

pub fn footer_action_row(inline: bool) -> Div {
    div()
        .flex()
        .gap_1()
        .when(inline, |row| row.items_center().gap_3())
        .when(!inline, |row| row.flex_col())
}

pub fn details_drawer(palette: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(palette.panel_border())
        .bg(palette.surface_fill())
}

pub fn details_chevron(open: bool) -> Icon {
    Icon::new(if open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    })
    .size(px(14.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_breakpoint_preserves_each_stages_minimum_at_scale() {
        for (sidebar, stage_minimum) in [(InlineSidebar::Video, 600.), (InlineSidebar::Live, 440.)] {
            let shell = PlaybackShell::new(1.25);
            let breakpoint = (stage_minimum + 240. + 3. * PAGE_INSET) * shell.scale();
            assert_eq!(
                shell.column_widths(breakpoint - 1., Some(sidebar), Some(400.)),
                ColumnWidths {
                    main: breakpoint - 1. - 2. * shell.inset(),
                    sidebar: None,
                }
            );
            assert_eq!(
                shell.column_widths(breakpoint, Some(sidebar), Some(400.)),
                ColumnWidths {
                    main: stage_minimum * shell.scale(),
                    sidebar: Some(240. * shell.scale()),
                }
            );
        }
    }

    #[test]
    fn wide_columns_preserve_the_total_width_and_can_be_forced_to_stack() {
        let shell = PlaybackShell::new(1.);
        let wide = shell.column_widths(1440., Some(InlineSidebar::Video), None);
        assert_eq!(wide.sidebar, Some(320.));
        assert_eq!(wide.main, 1048.);
        assert_eq!(wide.main + wide.sidebar.unwrap() + 3. * shell.inset(), 1440.);
        assert_eq!(
            shell.column_widths(1440., None, Some(400.)),
            ColumnWidths { main: 1392., sidebar: None }
        );
        assert_eq!(shell.column_widths(0., None, None).main, 1.);
    }

    #[test]
    fn automatic_sidebar_uses_space_released_by_a_height_limited_stage() {
        let shell = PlaybackShell::new(1.25);
        let video = Some(InlineSidebar::Video);
        let available = 1440. * shell.scale();

        assert_eq!(
            shell.fitted_column_widths(available, video, None, 920. * shell.scale()),
            ColumnWidths { main: 1150., sidebar: Some(560.) },
        );
        assert_eq!(
            shell.fitted_column_widths(available, video, None, 704. * shell.scale()),
            ColumnWidths { main: 1110., sidebar: Some(600.) },
        );
        assert_eq!(
            shell.fitted_column_widths(available, video, None, available),
            shell.column_widths(available, video, None),
        );
    }

    #[test]
    fn height_limit_preserves_full_row_during_sidebar_drag_and_narrow_page_breakpoint() {
        let shell = PlaybackShell::new(1.);
        let video = Some(InlineSidebar::Video);

        for width in [240., 260., 448., 480.] {
            assert_eq!(
                shell.fitted_column_widths(1440., video, Some(width), 920.),
                shell.column_widths(1440., video, Some(width)),
            );
        }
        assert_eq!(
            shell.fitted_column_widths(900., video, None, 540.),
            ColumnWidths { main: 540., sidebar: None },
        );
        assert_eq!(
            shell.fitted_column_widths(912., video, None, 540.),
            ColumnWidths { main: 600., sidebar: Some(240.) },
        );
    }

    #[test]
    fn sidebar_drag_clamps_in_logical_units_and_can_reset() {
        let shell = PlaybackShell::new(1.25);
        for (available, width, expected, applied) in [
            (2000., Some(80.), Some(240.), Some(300.)),
            (2000., Some(800.), Some(480.), Some(600.)),
            (1225., Some(800.), Some(308.), Some(385.)),
            (1100., Some(800.), Some(240.), None),
            (2000., None, None, Some(400.)),
        ] {
            let sidebar = InlineSidebar::Video;
            let resized = shell.resized_sidebar(available, sidebar, width);
            assert_eq!(resized, expected);
            assert_eq!(shell.column_widths(available, Some(sidebar), resized).sidebar, applied);
        }
    }

    #[test]
    fn theater_push_reserves_only_the_revealed_width() {
        for width in [320., 520.] {
            let viewport = 1240.;
            let drawer = ExpandedSidebar::new(viewport, width, 0.5, true);
            assert_eq!(drawer.mode, TheaterDrawerMode::Push);
            assert_eq!(drawer.overlay_width(), 0.);
            assert_eq!(drawer.right_offset(), -width * 0.5);
            assert_eq!(ExpandedSidebar::stage_width(viewport, Some(drawer)), viewport - width * 0.5);
            let open = ExpandedSidebar::new(viewport, width, 1., true);
            assert_eq!(ExpandedSidebar::stage_width(viewport, Some(open)), viewport - width);
            assert!(ExpandedSidebar::stage_width(viewport, Some(open)) >= 720.);
        }
        assert_eq!(ExpandedSidebar::stage_width(1240., None), 1240.);
    }

    #[test]
    fn narrow_theater_and_fullscreen_overlay_leave_the_stage_width_unchanged() {
        for (viewport, theater) in [(1239., true), (1440., false), (560., true)] {
            let width = PlayerSidebarWidth::from(520).fits(viewport);
            let drawer = ExpandedSidebar::new(viewport, width, 0.5, theater);
            assert_eq!(drawer.mode, TheaterDrawerMode::Overlay);
            assert_eq!(drawer.overlay_width(), width * 0.5);
            assert_eq!(drawer.right_offset(), -width * 0.5);
            assert_eq!(ExpandedSidebar::stage_width(viewport, Some(drawer)), viewport);
        }
        assert_eq!(ExpandedSidebar::stage_width(0., None), 1.);
    }
}
