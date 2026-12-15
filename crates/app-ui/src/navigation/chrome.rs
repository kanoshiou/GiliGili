use std::{
    ops::RangeInclusive,
    time::{Duration, Instant},
};

use app_core::{
    accounts::{Identity, Purpose},
    space::account::ProfileSummary,
};
use gpui_kit::{
    Anchor, App, Axis, Context, CursorStyle, Div, ElementId, Empty, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window,
    assets::IconName,
    base::{MotionStatus, ResizeHandleState, Transition, transition_with_status},
    canvas,
    component::{
        Disableable, Icon, Selectable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
    },
    div,
    prelude::*,
    px, rgb,
};

mod theater;
#[path = "titlebar.rs"]
mod titlebar;

pub(crate) use theater::TheaterView;
pub(crate) use titlebar::TOP_HEIGHT;
pub(crate) use ui_kit::ui::toolbar::{ToolbarButton, ToolbarTab};

use super::{Destination, PrimaryNavigationPosition};
use crate::{
    MainView, NavigatePrimary, account_view, messages_view,
    preferences::NavigationLayout,
    ui::{
        self, Palette,
        split::{HandleEdge, rail_handle, resize_rail},
    },
};

pub(crate) use ui_kit::ui::page::PAGE_INSET as INSET;
pub(crate) const BOTTOM_HEIGHT: f32 = 56.;
const SIDEBAR: f32 = 144.;
const MIN_SIDEBAR: f32 = 128.;
const RAIL: f32 = 65.;
const MIN_SIDEBAR_VIEWPORT: f32 = 10. * MIN_SIDEBAR;
const MAX_SIDEBAR_SHARE: f32 = 1. / 15.;
const SIDEBAR_BUTTON_SIZE: f32 = 45.;
const SIDEBAR_ICON: f32 = 20.;
const SIDEBAR_VERTICAL_INSET: f32 = 12.;
const SIDEBAR_BUTTON_INSET: f32 = 10.;
const SIDEBAR_DRAG_THRESHOLD: f64 = 2.;

#[derive(Default)]
pub(crate) struct PageFade {
    visit: Option<u64>,
    started: Option<Instant>,
}

impl PageFade {
    fn start(&mut self, visit: u64, enabled: bool, now: Instant) -> Option<Instant> {
        let changed = self.visit.replace(visit).is_some_and(|previous| previous != visit);
        if !enabled {
            self.started = None;
            return None;
        }
        if self
            .started
            .is_some_and(|start| now.duration_since(start) >= ui::motion::PAGE)
        {
            self.started = None;
        }
        if changed {
            self.started.get_or_insert(now);
        }
        self.started
    }

    pub(crate) fn layer(
        &mut self,
        visit: u64,
        enabled: bool,
        palette: Palette,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let start = self.start(visit, enabled && !cx.reduce_motion(), cx.background_executor().now())?;
        Some(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.paint_region(bounds, cx, move |window, cx| {
                        let elapsed = cx.background_executor().now().saturating_duration_since(start);
                        if cx.reduce_motion() || elapsed >= ui::motion::PAGE {
                            return false;
                        }
                        let progress =
                            ui::motion::ease(elapsed.as_secs_f32() / ui::motion::PAGE.as_secs_f32());
                        let color = rgb(palette.background).opacity(0.25 * (1. - progress));
                        window.paint_quad(gpui_kit::fill(bounds, color));
                        true
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Expanded,
    Rail,
}

pub(crate) struct SidebarLayout {
    pub(crate) width: f32,
    pub(crate) reserved: f32,
    label_reveal: f32,
    resizable: bool,
}

struct SidebarDrag {
    origin: Point<Pixels>,
    start_width: f32,
    width: Option<f32>,
}

pub(crate) struct Sidebar {
    requested_mode: SidebarMode,
    expanded_width: f32,
    drag: Option<SidebarDrag>,
    last_size: Option<(f32, f32)>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            requested_mode: SidebarMode::Rail,
            expanded_width: SIDEBAR,
            drag: None,
            last_size: None,
        }
    }
}

impl Sidebar {
    fn toggle(&mut self) {
        self.drag = None;
        self.requested_mode = match self.requested_mode {
            SidebarMode::Expanded => SidebarMode::Rail,
            SidebarMode::Rail => SidebarMode::Expanded,
        };
    }

    fn control_scale(scale: f32) -> f32 {
        if cfg!(target_os = "macos") {
            scale.max(1.)
        } else {
            scale
        }
    }

    fn rail_width(scale: f32) -> f32 {
        RAIL * Self::control_scale(scale)
    }

    fn expanded_width_range(viewport: f32, scale: f32) -> Option<RangeInclusive<f32>> {
        let scale = Self::control_scale(scale);
        let minimum = MIN_SIDEBAR * scale;
        let maximum = (viewport * MAX_SIDEBAR_SHARE).max(minimum);
        (viewport >= MIN_SIDEBAR_VIEWPORT * scale).then_some(minimum..=maximum)
    }

    fn layout(&mut self, viewport: f32, scale: f32, window: &mut Window, cx: &mut App) -> SidebarLayout {
        let rail = Self::rail_width(scale);
        let Some(expanded) = Self::expanded_width_range(viewport, scale) else {
            self.drag = None;
            self.last_size = None;
            return SidebarLayout {
                width: rail,
                reserved: rail,
                label_reveal: 0.,
                resizable: false,
            };
        };
        let (minimum, maximum) = expanded.into_inner();
        let target = if let Some(drag) = &self.drag {
            drag.width.unwrap_or(drag.start_width).clamp(rail, maximum)
        } else {
            match self.requested_mode {
                SidebarMode::Rail => rail,
                SidebarMode::Expanded => (self.expanded_width * scale).clamp(minimum, maximum),
            }
        };
        let size = (viewport, scale);
        let resized = self.last_size.replace(size) != Some(size);
        let duration = if resized || self.drag.is_some() {
            Duration::ZERO
        } else {
            ui::motion::SIDEBAR
        };
        let sample = transition_with_status(
            "navigation-sidebar-width",
            target,
            Transition::new(duration),
            window,
            cx,
        );
        let width = sample.value;
        SidebarLayout {
            width,
            reserved: if sample.status == MotionStatus::Running {
                rail
            } else {
                width
            },
            label_reveal: ((width - rail) / (minimum - rail)).clamp(0., 1.),
            resizable: true,
        }
    }

    fn finish_drag(&mut self, event: &MouseUpEvent, viewport: f32, scale: f32) -> bool {
        let Some(SidebarDrag { origin, width, .. }) = self.drag.take() else {
            return false;
        };
        let Some(width) = width else {
            if event.click_count == 2 && (event.position - origin).magnitude() <= SIDEBAR_DRAG_THRESHOLD
            {
                self.requested_mode = SidebarMode::Rail;
                self.expanded_width = SIDEBAR;
            }
            return true;
        };
        let Some(expanded) = Self::expanded_width_range(viewport, scale) else {
            return true;
        };
        let rail = Self::rail_width(scale);
        let (minimum, maximum) = expanded.into_inner();
        let width = width.clamp(rail, maximum);
        if width < (rail + minimum) / 2. {
            self.requested_mode = SidebarMode::Rail;
        } else {
            self.requested_mode = SidebarMode::Expanded;
            self.expanded_width = width.max(minimum) / scale;
        }
        true
    }
}

impl MainView {
    pub(crate) fn sidebar_layout(
        &mut self,
        visible: bool,
        viewport: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SidebarLayout> {
        if visible && self.settings.navigation.layout == NavigationLayout::Sidebar {
            Some(self.sidebar.layout(viewport, self.settings.scale(), window, cx))
        } else {
            self.sidebar.drag = None;
            self.sidebar.last_size = None;
            None
        }
    }

    pub(crate) fn finish_sidebar_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.finish_drag(
            event,
            f32::from(gpui_kit::component::window_content_size(window).width),
            self.settings.scale(),
        ) {
            cx.notify();
        }
    }

    pub(crate) fn cancel_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.settings.navigation.layout == NavigationLayout::Sidebar {
            self.sidebar.toggle();
            cx.notify();
        }
    }

    fn move_sidebar_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.sidebar.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_sidebar_drag(cx);
            return;
        }
        let delta = event.position - drag.origin;
        if drag.width.is_none() && delta.magnitude() <= SIDEBAR_DRAG_THRESHOLD {
            return;
        }
        let width = Some(drag.start_width + f32::from(delta.x));
        if drag.width != width {
            drag.width = width;
            cx.notify();
        }
    }

    pub(crate) fn sidebar_bar(
        &self,
        active: Option<Destination>,
        layout: SidebarLayout,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        let horizontal_inset = (Sidebar::rail_width(scale) - SIDEBAR_BUTTON_SIZE * scale) / 2.;
        let SidebarLayout { width, label_reveal, resizable, .. } = layout;
        let main = self.settings.navigation.primary_destinations();
        let tools = self.settings.navigation.sidebar_tools();
        let sidebar =
            div()
                .flex()
                .flex_none()
                .flex_col()
                .min_h_0()
                .w(px(width))
                .relative()
                .bg(palette.chrome_fill())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .py(px(SIDEBAR_VERTICAL_INSET * scale))
                        .px(px(horizontal_inset))
                        .child(div().id("sidebar-scroll").flex_1().min_h_0().overflow_y_scroll().child(
                            div().flex().flex_col().gap(px(15. * scale)).children(main.map(
                                |destination| {
                                    self.navigation_item(
                                        destination,
                                        active,
                                        Some(label_reveal),
                                        palette,
                                        cx,
                                    )
                                },
                            )),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_col()
                                .mt(px(10. * scale))
                                .pt(px(10. * scale))
                                .gap(px(10. * scale))
                                .border_t_1()
                                .border_color(palette.panel_border())
                                .children(tools.map(|destination| {
                                    self.navigation_item(
                                        destination,
                                        active,
                                        Some(label_reveal),
                                        palette,
                                        cx,
                                    )
                                })),
                        ),
                );
        let show_divider = palette.chrome_divider().a > 0.;
        if !resizable {
            if !show_divider {
                return sidebar;
            }
            return sidebar.children(resize_rail(
                Axis::Horizontal,
                Some(HandleEdge::Trailing),
                palette,
                ResizeHandleState::Idle,
            ));
        }
        sidebar
            .child(
                rail_handle::<(), Empty>(
                    "sidebar-divider",
                    Axis::Horizontal,
                    HandleEdge::Trailing,
                    palette,
                    show_divider,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        if !cx.has_active_drag() {
                            view.sidebar.drag = Some(SidebarDrag {
                                origin: event.position,
                                start_width: width,
                                width: None,
                            });
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                canvas(|_, _, _| {}, {
                    let dragging = matches!(self.sidebar.drag, Some(SidebarDrag { width: Some(_), .. }));
                    let move_drag = cx.listener(|view, event, _, cx| view.move_sidebar_drag(event, cx));
                    move |_, (), window, _| {
                        if dragging {
                            window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                        }
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase.capture() {
                                move_drag(event, window, cx);
                            }
                        });
                    }
                })
                .absolute()
                .inset_0(),
            )
    }

    pub(crate) fn bottom_navigation_bar(
        &self,
        active: Option<Destination>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        let mut destinations: Vec<_> = self
            .settings
            .navigation
            .destinations
            .iter()
            .filter(|entry| entry.visible)
            .map(|entry| entry.item)
            .collect();
        let overflow = if destinations.len() > 5 {
            destinations.split_off(4)
        } else {
            Vec::new()
        };
        let overflow_selected = active.is_some_and(|active| overflow.contains(&active));
        let weak = cx.weak_entity();
        div()
            .flex()
            .flex_none()
            .bg(palette.chrome_fill())
            .border_color(palette.chrome_divider())
            .w_full()
            .h(px(BOTTOM_HEIGHT * scale))
            .border_t_1()
            .track_focus(&self.bottom_navigation_focus)
            .children(
                destinations
                    .into_iter()
                    .map(|destination| self.navigation_item(destination, active, None, palette, cx)),
            )
            .when(!overflow.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .relative()
                        .child(
                            nav_button(
                                "navigation-more",
                                Icon::new(IconName::Ellipsis).size(px(16. * scale)),
                                "更多",
                                overflow_selected,
                                None,
                                scale,
                                palette,
                            )
                            .dropdown_menu_with_anchor(
                                Anchor::BottomRight,
                                move |mut menu, _, _| {
                                    for &destination in &overflow {
                                        let weak = weak.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(destination.label())
                                                .icon(destination.icon())
                                                .on_click(move |_, window, cx| {
                                                    let _ = weak.update(cx, |view, cx| {
                                                        view.navigate_sidebar(destination, window, cx)
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                },
                            ),
                        )
                        .children(overflow_selected.then(|| bottom_marker(scale, palette))),
                )
            })
    }

    fn navigation_item(
        &self,
        destination: Destination,
        active: Option<Destination>,
        sidebar_label_reveal: Option<f32>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        let selected = active == Some(destination);
        let bottom = sidebar_label_reveal.is_none();
        let compact_badge = sidebar_label_reveal.is_some_and(|reveal| reveal < 1.);
        let unread = if destination == Destination::Messages {
            self.messages.read(cx).badge(self.settings.messages)
        } else {
            0
        };
        let me = destination == Destination::Me;
        let account = me.then(|| self.main_account(cx));
        let icon_size = px(if bottom { 16. } else { SIDEBAR_ICON } * scale);
        let avatar = account
            .as_ref()
            .and_then(|(_, summary)| summary.and_then(|summary| summary.avatar.as_ref()));
        let icon = match avatar {
            Some(url) => ui::avatar(Some(url))
                .size(icon_size)
                .flex_none()
                .rounded_full()
                .into_any_element(),
            None => {
                let icon = if bottom {
                    Icon::new(destination.icon())
                } else {
                    ui::icons::sidebar_icon(destination.icon())
                };
                icon.size(icon_size).into_any_element()
            }
        };
        let label = if let Some((name, _)) = account {
            format!("{} · {name}", destination.label())
        } else {
            messages_view::count_label(destination.label(), unread)
        };
        let position = PrimaryNavigationPosition::of(destination, &self.settings.navigation);
        let hint = match destination {
            Destination::Settings => self.guide.hints.get(crate::shortcuts::Shortcut::PlayerSettings),
            Destination::Search => self.guide.hints.get(crate::shortcuts::Shortcut::Search),
            _ => position.and_then(|position| self.guide.hints.primary(position)),
        };
        let (icon, trailing) = match hint {
            Some(key) if bottom || compact_badge => (
                div()
                    .size(icon_size)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::keycaps::hint_cap(key, scale, cx))
                    .into_any_element(),
                None,
            ),
            key => (icon, key),
        };
        let button = nav_button(
            ("navigate", destination as usize),
            icon,
            destination.label(),
            selected,
            sidebar_label_reveal,
            scale,
            palette,
        )
        .when_some(position, |button, position| {
            button.tooltip_with_action(destination.label(), &NavigatePrimary(position), Some("Global"))
        })
        .when(me, |button| button.tooltip(label.clone()))
        .accessibility_label(label)
        .on_click(
            cx.listener(move |view, _, window, cx| view.navigate_sidebar(destination, window, cx)),
        );
        let button = if me {
            let anchor = if bottom {
                Anchor::BottomRight
            } else {
                Anchor::LeftCenter
            };
            account_view::switcher(
                self.account_view.clone(),
                button,
                anchor,
                MouseButton::Right,
                scale,
                palette,
            )
            .into_any_element()
        } else {
            button.into_any_element()
        };
        div()
            .relative()
            .when(bottom, |item| item.flex_1().min_w_0().h_full())
            .when(!bottom, |item| item.w_full().flex_none())
            .child(button)
            .children(trailing.map(|key| {
                div()
                    .absolute()
                    .right(px(10. * scale))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(ui::keycaps::hint_cap(key, scale, cx))
            }))
            .children((selected && bottom).then(|| bottom_marker(scale, palette)))
            .children((unread > 0).then(|| {
                Self::message_badge(unread, compact_badge, if bottom { 1. } else { scale }, palette)
            }))
    }

    pub(crate) fn main_account<'a>(&self, cx: &'a App) -> (String, Option<&'a ProfileSummary>) {
        let accounts = self.account_view.read(cx);
        match accounts.snapshot() {
            Ok(saved) => match saved.selected(Purpose::Main) {
                Identity::Guest => ("游客".into(), None),
                identity => (saved.label(identity), accounts.summary(identity)),
            },
            Err(_) => ("账号不可用".into(), None),
        }
    }

    fn message_badge(count: u64, compact: bool, scale: f32, palette: Palette) -> Div {
        let max_count = if compact { 9 } else { 99 };
        let height = if compact { 12. } else { 16. };
        div()
            .absolute()
            .top_0()
            .right_0()
            .min_w(px(height * scale))
            .px(px(if compact { 2. } else { 4. } * scale))
            .rounded(px(4.))
            .bg(rgb(palette.primary_fill()))
            .text_size(px(if compact { 9. } else { 11. } * scale))
            .line_height(px(height * scale))
            .text_center()
            .text_color(rgb(palette.on_accent()))
            .child(if count > max_count {
                format!("{max_count}+")
            } else {
                count.to_string()
            })
    }
}

fn nav_button(
    id: impl Into<ElementId>,
    icon: impl IntoElement,
    label: &'static str,
    selected: bool,
    sidebar_label_reveal: Option<f32>,
    scale: f32,
    palette: Palette,
) -> Button {
    let bottom = sidebar_label_reveal.is_none();
    let height = if bottom {
        BOTTOM_HEIGHT
    } else {
        SIDEBAR_BUTTON_SIZE
    };
    let content = div()
        .flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(if bottom { 2. } else { 8. } * scale))
        .when(bottom, |content| content.flex_col())
        .when(!bottom, |content| {
            let inset = (SIDEBAR_BUTTON_SIZE - SIDEBAR_ICON) / 2. - SIDEBAR_BUTTON_INSET;
            content.pl(px(inset * scale))
        })
        .child(icon)
        .when(sidebar_label_reveal != Some(0.), |content| {
            content.child(
                div()
                    .text_size(px(13. * scale))
                    .line_height(px(18. * scale))
                    .whitespace_nowrap()
                    .when_some(sidebar_label_reveal, |label, reveal| {
                        label.min_w_0().overflow_hidden().opacity(reveal)
                    })
                    .child(label),
            )
        });
    Button::new(id)
        .ghost()
        .selected(selected)
        .w_full()
        .h(px(height * scale))
        .px(px(if bottom { 0. } else { SIDEBAR_BUTTON_INSET } * scale))
        .rounded(px(if bottom { 0. } else { 4. }))
        .when(selected, |button| {
            button
                .bg(palette.selection_fill())
                .text_color(rgb(palette.chrome_accent()))
                .when(palette.has_wallpaper(), |button| button.font_weight(FontWeight::SEMIBOLD))
        })
        .tooltip_show_delay(std::time::Duration::from_millis(400))
        .tooltip(label)
        .accessibility_label(label)
        .child(content)
}

fn bottom_marker(scale: f32, palette: Palette) -> Div {
    div()
        .absolute()
        .bg(rgb(palette.primary_fill()))
        .top(px(4. * scale))
        .left_1_2()
        .ml(px(-12. * scale))
        .w(px(24. * scale))
        .h(px(2. * scale))
}

pub(crate) fn workspace_size(window: &Window, scale: f32, player_fullscreen: bool) -> [f32; 2] {
    let size = gpui_kit::component::window_content_size(window);
    let toolbar = if player_fullscreen { 0. } else { TOP_HEIGHT * scale };
    [f32::from(size.width), (f32::from(size.height) - toolbar).max(1.)]
}

#[test]
fn theater_controls_fit_inside_the_window_frame() {
    use gpui_kit::{Decorations, TestAppContext, TestDispatcher, Tiling, component::Root};

    struct Theater;

    impl Render for Theater {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let [width, height] = workspace_size(window, 1.25, false);
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().h(px(TOP_HEIGHT * 1.25)).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .debug_selector(|| "available".into())
                        .child(
                            ui::player::stage(height, false).w(px(width)).child(
                                ui::player::strip(ui::player::VOD_STRIP, false)
                                    .absolute()
                                    .bottom_0()
                                    .debug_selector(|| "controls".into()),
                            ),
                        ),
                )
        }
    }

    let mut app = TestAppContext::build(TestDispatcher::new(0), None);
    app.update(gpui_kit::init);
    let (_, cx) = app.add_window_view(|window, cx| Root::new(cx.new(|_| Theater), window, cx));
    let handle = cx.update(|window, _| window.window_handle());
    for decorations in [
        Decorations::Client { tiling: Tiling::default() },
        Decorations::Client {
            tiling: Tiling { top: true, left: true, ..Default::default() },
        },
        Decorations::Client { tiling: Tiling::tiled() },
        Decorations::Server,
    ] {
        cx.simulate_window_decorations_change(handle, decorations);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let available = cx.debug_bounds("available").unwrap();
        let controls = cx.debug_bounds("controls").unwrap();
        assert_eq!(controls.bottom(), available.bottom(), "{decorations:?}");
        assert_eq!(controls.right(), available.right(), "{decorations:?}");
    }
}

#[test]
fn rapid_navigation_keeps_one_fade_and_playback_cancels_it() {
    let mut fade = PageFade::default();
    let now = Instant::now();
    assert_eq!(fade.start(1, true, now), None);
    assert_eq!(fade.start(2, true, now), Some(now));
    assert_eq!(fade.start(1, true, now + ui::motion::PAGE / 2), Some(now));
    assert_eq!(fade.start(1, true, now + ui::motion::PAGE), None);
    let next = now + ui::motion::PAGE * 2;
    assert_eq!(fade.start(3, true, next), Some(next));
    assert_eq!(fade.start(4, false, next), None);
    assert_eq!(fade.start(4, true, next), None);
}

#[test]
fn sidebar_reverses_in_place_and_resizes_the_content_only_at_rest() {
    use gpui_kit::{TestAppContext, TestDispatcher};

    struct Navigation(Sidebar, SidebarLayout);

    impl Render for Navigation {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.1 = self.0.layout(1440., 1., window, cx);
            div().w(px(self.1.width))
        }
    }

    let mut app = TestAppContext::build(TestDispatcher::new(0), None);
    let executor = app.executor();
    let (view, cx) = app.add_window_view(|_, _| {
        Navigation(
            Sidebar::default(),
            SidebarLayout {
                width: RAIL,
                reserved: RAIL,
                label_reveal: 0.,
                resizable: true,
            },
        )
    });
    let draw = |cx: &mut gpui_kit::VisualTestContext, elapsed| {
        executor.advance_clock(elapsed);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let layout = &view.read(cx).1;
            (layout.width, layout.reserved)
        })
    };
    let toggle = |cx: &mut gpui_kit::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.0.toggle();
            cx.notify();
        });
        draw(cx, Duration::ZERO)
    };
    assert_eq!(draw(cx, Duration::ZERO), (RAIL, RAIL));
    assert_eq!(toggle(cx), (RAIL, RAIL));
    let partial = draw(cx, ui::motion::SIDEBAR / 3);
    assert!(partial.0 > RAIL && partial.0 < MIN_SIDEBAR);
    assert_eq!(partial.1, RAIL);
    assert_eq!(toggle(cx), partial);
    let reversing = draw(cx, ui::motion::SIDEBAR / 6);
    assert!(reversing.0 < partial.0 && reversing.0 > RAIL);
    assert_eq!(toggle(cx), reversing);
    assert_eq!(draw(cx, ui::motion::SIDEBAR), (MIN_SIDEBAR, MIN_SIDEBAR));
    toggle(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    assert_eq!(draw(cx, Duration::ZERO), (RAIL, RAIL));
    assert_eq!(toggle(cx), (MIN_SIDEBAR, MIN_SIDEBAR));
}
