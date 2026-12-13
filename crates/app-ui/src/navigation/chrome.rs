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
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, StyleRefinement, Window,
    assets::IconName,
    base::{ResizeHandleState, animation::ease_out_cubic},
    canvas,
    component::{
        Disableable, Icon, Selectable, WindowExt,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        popover::{Popover, PopoverState},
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
pub(crate) use ui_kit::ui::toolbar::{TOOLBAR_BUTTON, ToolbarButton, ToolbarTab};

use super::{Destination, PrimaryNavigationPosition};
use ui_core::{actions::OpenSettings, navigation::SettingsSection as Section};

use ui_core::accounts::AccountChanges;
use crate::{
    MainView, NavigatePrimary,
    account_view::{self, AccountView},
    application, messages_view,
    preferences::NavigationLayout,
    ui::{
        self, Palette,
        split::{HandleEdge, rail_handle, resize_rail},
    },
};

pub(crate) use ui_kit::ui::page::PAGE_INSET as INSET;
pub(crate) use ui_kit::ui::page::content_width;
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
const SIDEBAR_SNAP_DURATION: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Expanded,
    Rail,
}

pub(crate) struct SidebarLayout {
    pub(crate) width: f32,
    label_reveal: f32,
    resizable: bool,
}

struct SidebarDrag {
    origin: Point<Pixels>,
    start_width: f32,
    width: Option<f32>,
}

enum SidebarMotion {
    Idle,
    Dragging(SidebarDrag),
    Snapping { from: f32, started_at: Instant },
}

pub(crate) struct Sidebar {
    requested_mode: SidebarMode,
    expanded_width: f32,
    motion: SidebarMotion,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            requested_mode: SidebarMode::Rail,
            expanded_width: SIDEBAR,
            motion: SidebarMotion::Idle,
        }
    }
}

impl Sidebar {
    fn toggle(&mut self) {
        self.motion = SidebarMotion::Idle;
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

    fn layout(&mut self, viewport: f32, scale: f32, window: &Window, cx: &App) -> SidebarLayout {
        let rail = Self::rail_width(scale);
        let Some(expanded) = Self::expanded_width_range(viewport, scale) else {
            self.motion = SidebarMotion::Idle;
            return SidebarLayout { width: rail, label_reveal: 0., resizable: false };
        };
        let (minimum, maximum) = expanded.into_inner();
        let target = match self.requested_mode {
            SidebarMode::Rail => rail,
            SidebarMode::Expanded => (self.expanded_width * scale).clamp(minimum, maximum),
        };
        let width = match &self.motion {
            SidebarMotion::Dragging(drag) => drag.width.unwrap_or(drag.start_width).clamp(rail, maximum),
            SidebarMotion::Snapping { from, started_at }
                if started_at.elapsed() < SIDEBAR_SNAP_DURATION && !cx.reduce_motion() =>
            {
                let from = from.clamp(rail, maximum);
                let progress = started_at.elapsed().as_secs_f32() / SIDEBAR_SNAP_DURATION.as_secs_f32();
                window.request_animation_frame();
                from + (target - from) * ease_out_cubic(progress)
            }
            _ => {
                self.motion = SidebarMotion::Idle;
                target
            }
        };
        SidebarLayout {
            width,
            label_reveal: ((width - rail) / (minimum - rail)).clamp(0., 1.),
            resizable: true,
        }
    }

    fn finish_drag(&mut self, event: &MouseUpEvent, viewport: f32, scale: f32, animate: bool) -> bool {
        let SidebarMotion::Dragging(drag) = &self.motion else {
            return false;
        };
        let SidebarDrag { origin, width, .. } = *drag;
        self.motion = SidebarMotion::Idle;
        let Some(width) = width else {
            if event.click_count == 2 && (event.position - origin).magnitude() <= SIDEBAR_DRAG_THRESHOLD
            {
                *self = Self::default();
            }
            return true;
        };
        let Some(expanded) = Self::expanded_width_range(viewport, scale) else {
            return true;
        };
        let rail = Self::rail_width(scale);
        let (minimum, maximum) = expanded.into_inner();
        let width = width.clamp(rail, maximum);
        let target = if width < (rail + minimum) / 2. {
            self.requested_mode = SidebarMode::Rail;
            rail
        } else {
            self.requested_mode = SidebarMode::Expanded;
            let expanded_width = width.max(minimum);
            self.expanded_width = expanded_width / scale;
            expanded_width
        };
        if animate && width != target {
            self.motion = SidebarMotion::Snapping { from: width, started_at: Instant::now() };
        }
        true
    }
}

impl MainView {
    pub(crate) fn sidebar_layout(
        &mut self,
        visible: bool,
        viewport: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<SidebarLayout> {
        if visible && self.settings.navigation.layout == NavigationLayout::Sidebar {
            Some(self.sidebar.layout(viewport, self.settings.scale(), window, cx))
        } else {
            self.sidebar.motion = SidebarMotion::Idle;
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
            f32::from(window.viewport_size().width),
            self.settings.scale(),
            !cx.reduce_motion(),
        ) {
            cx.notify();
        }
    }

    pub(crate) fn cancel_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if matches!(self.sidebar.motion, SidebarMotion::Dragging(_)) {
            self.sidebar.motion = SidebarMotion::Idle;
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
        let SidebarMotion::Dragging(drag) = &mut self.sidebar.motion else {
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
        let SidebarLayout { width, label_reveal, resizable } = layout;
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
                            view.sidebar.motion = SidebarMotion::Dragging(SidebarDrag {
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
                    let dragging = matches!(
                        self.sidebar.motion,
                        SidebarMotion::Dragging(SidebarDrag { width: Some(_), .. })
                    );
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
        let button = nav_button(
            ("navigate", destination as usize),
            icon,
            destination.label(),
            selected,
            sidebar_label_reveal,
            scale,
            palette,
        )
        .when_some(
            PrimaryNavigationPosition::of(destination, &self.settings.navigation),
            |button, position| {
                button.tooltip_with_action(
                    destination.label(),
                    &NavigatePrimary(position),
                    Some("Global"),
                )
            },
        )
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
            self.account_popover("navigation-accounts", button, anchor, MouseButton::Right, palette)
                .into_any_element()
        } else {
            button.into_any_element()
        };
        div()
            .relative()
            .when(bottom, |item| item.flex_1().min_w_0().h_full())
            .when(!bottom, |item| item.w_full().flex_none())
            .child(button)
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

    pub(crate) fn account_popover(
        &self,
        id: &'static str,
        trigger: Button,
        anchor: Anchor,
        mouse_button: MouseButton,
        palette: Palette,
    ) -> Popover {
        let accounts = self.account_view.clone();
        let refresh = accounts.clone();
        let scale = self.settings.scale();
        Popover::new(id)
            .anchor(anchor)
            .offset(px(6. * scale))
            .mouse_button(mouse_button)
            .trigger_style(StyleRefinement::default().w_full())
            .trigger(trigger)
            .p_1()
            .on_open_change(move |open, _, cx| {
                if *open {
                    refresh.update(cx, AccountView::refresh_memberships);
                }
            })
            .content(move |_, window, cx| account_menu(accounts.read(cx), scale, palette, window, cx))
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
            .bg(rgb(palette.accent))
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

fn account_menu(
    accounts: &AccountView,
    scale: f32,
    palette: Palette,
    window: &Window,
    cx: &Context<PopoverState>,
) -> Div {
    let viewport = window.viewport_size();
    let title = |label: &'static str| {
        div()
            .px_2()
            .py_1()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(palette.muted))
            .child(label)
    };
    let button = |id: ElementId| {
        Button::new(id)
            .ghost()
            .flex_none()
            .w_full()
            .min_h(px(34. * scale))
            .px_2()
    };
    let action = |id: &'static str, icon, label: &'static str| {
        button(id.into()).accessibility_label(label).child(
            div()
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).size(px(16. * scale)))
                .child(div().truncate().child(label)),
        )
    };
    let mut menu = div()
        .max_w(px(288. * scale).min((viewport.width - px(40.)).max(px(1.))))
        .flex()
        .flex_col()
        .child(title("切换当前账号（全部用途）"));
    if let Ok(saved) = accounts.snapshot() {
        let main = saved.selected(Purpose::Main);
        let mut split = saved.assignments().filter(|&(_, identity)| identity != main).peekable();
        let is_split = split.peek().is_some();
        let choices = saved.accounts.iter().map(|account| {
            (
                Identity::Saved(account.mid),
                ("switch-account", account.mid.get()).into(),
                account.name.as_str(),
            )
        });
        let rows = choices
            .chain([(Identity::Guest, "switch-guest".into(), "匿名 / 游客模式")])
            .map(|(identity, id, name)| {
                let selected = !is_split && identity == main;
                let profile = accounts.summary(identity);
                let avatar = profile.and_then(|profile| profile.avatar.as_ref());
                let membership = account_view::membership_label(profile);
                button(id)
                    .accessibility_label(
                        if selected {
                            format!("{name}，当前全部用途")
                        } else {
                            name.to_owned()
                        } + &membership
                            .as_ref()
                            .map_or_else(String::new, |label| format!("，{label}")),
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        let result = application(cx).accounts().and_then(|store| {
                            AccountChanges::switch(store.as_ref(), None, identity, cx)
                        });
                        if let Err(error) = result {
                            window.push_notification(format!("无法切换账号：{error}"), cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .min_w_0()
                            .child(div().flex_none().w(px(14. * scale)).when(selected, |check| {
                                check.child(
                                    Icon::new(IconName::Check)
                                        .size(px(14. * scale))
                                        .text_color(rgb(palette.accent)),
                                )
                            }))
                            .child(account_view::avatar(avatar, px(24. * scale), palette))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(name.to_owned()))
                                    .children(membership.map(|membership| {
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(rgb(palette.muted))
                                            .child(membership)
                                    })),
                            ),
                    )
            });
        menu = menu
            .child(
                div()
                    .id("account-choices")
                    .max_h(viewport.height * 0.4)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .when(is_split, |menu| {
                menu.child(
                    div()
                        .mt_1()
                        .pt_1()
                        .pb_1()
                        .border_t_1()
                        .border_color(rgb(palette.border))
                        .child(title("当前分流状态"))
                        .children(split.map(|(purpose, identity)| {
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .px_2()
                                .py_0p5()
                                .text_xs()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(rgb(palette.muted))
                                        .child(purpose.label()),
                                )
                                .child(div().min_w_0().truncate().child(saved.label(identity)))
                        })),
                )
            });
    } else {
        menu = menu.child(title("无法读取已保存账号"));
    }
    menu.child(
        div()
            .mt_1()
            .pt_1()
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(action("add-account", IconName::Plus, "添加新账号…").on_click(cx.listener(
                |state, _, window, cx| {
                    state.dismiss(window, cx);
                    account_view::open_add_account(window, cx);
                },
            )))
            .child(action("manage-accounts", IconName::Settings, "管理账号与用途").on_click(
                cx.listener(|state, _, window, cx| {
                    state.dismiss(window, cx);
                    window.dispatch_action(Box::new(OpenSettings::Section(Section::Accounts)), cx);
                }),
            )),
    )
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
            button.bg(palette.selection_fill()).text_color(rgb(palette.accent))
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
        .bg(rgb(palette.accent))
        .top(px(4. * scale))
        .left_1_2()
        .ml(px(-12. * scale))
        .w(px(24. * scale))
        .h(px(2. * scale))
}
