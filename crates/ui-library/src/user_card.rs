use std::{collections::BTreeSet, num::NonZeroU64};

use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, SharedString, Stateful, Window,
    accesskit::Role,
    black,
    component::{ActiveTheme, Disableable, checkbox::Checkbox},
    div,
    prelude::*,
    px, rgb, white,
};

use ui_kit::ui::{
    Palette,
    grid::{CardGrid, VisibleRows},
    page::{BatchBar, SelectionMark, batch_done, library_body_width},
    rem,
};

const CARD_HEIGHT: f32 = 70.;

#[derive(Default)]
pub struct UserSelection(Option<BTreeSet<NonZeroU64>>);

impl UserSelection {
    pub fn is_active(&self) -> bool {
        self.0.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.0.as_ref().is_none_or(BTreeSet::is_empty)
    }

    pub fn toggle(&mut self) {
        self.0 = self.0.is_none().then(BTreeSet::new);
    }

    pub fn finish(&mut self) {
        self.0 = None;
    }

    pub fn clear(&mut self) {
        if let Some(selected) = &mut self.0 {
            selected.clear();
        }
    }

    pub fn targets(&self) -> BTreeSet<NonZeroU64> {
        self.0.clone().unwrap_or_default()
    }

    pub fn contains(&self, uid: NonZeroU64) -> bool {
        self.0.as_ref().is_some_and(|selected| selected.contains(&uid))
    }

    pub fn set(&mut self, uid: NonZeroU64, checked: bool) {
        if let Some(selected) = &mut self.0 {
            if checked {
                selected.insert(uid);
            } else {
                selected.remove(&uid);
            }
        }
    }

    pub fn retain(&mut self, keep: impl FnMut(&NonZeroU64) -> bool) {
        if let Some(selected) = &mut self.0 {
            selected.retain(keep);
        }
    }

    pub fn batch_bar<V: 'static>(
        &self,
        candidates: impl IntoIterator<Item = NonZeroU64>,
        busy: bool,
        palette: Palette,
        selection: fn(&mut V) -> &mut Self,
        cx: &Context<V>,
    ) -> Option<BatchBar> {
        let selected = self.0.as_ref()?;
        let candidates: BTreeSet<_> = candidates.into_iter().collect();
        let all = SelectionMark::from_selection(
            !candidates.is_empty() && candidates.is_subset(selected),
            !selected.is_empty(),
        );
        let select_all = all
            .checkbox("select-loaded-users", "全选已加载")
            .disabled(busy || candidates.is_empty())
            .on_click(cx.listener(move |view, &checked: &bool, _, cx| {
                if let Some(selected) = &mut selection(view).0 {
                    selected.clear();
                    if checked {
                        selected.extend(&candidates);
                    }
                    cx.notify();
                }
            }));
        let done = batch_done("finish-user-selection").disabled(busy).on_click(cx.listener(
            move |view, _, _, cx| {
                selection(view).finish();
                cx.notify();
            },
        ));
        Some(BatchBar::new(palette, select_all, selected.len(), done))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct UserCardGrid(CardGrid);

impl UserCardGrid {
    pub fn new(width: f32, window: &Window) -> Self {
        const TWO_COLUMNS: f32 = 43.;
        const THREE_COLUMNS: f32 = 72.;
        let width = library_body_width(width, window);
        let width_in_rems = width / f32::from(window.rem_size());
        let columns = if width_in_rems >= THREE_COLUMNS {
            3
        } else if width_in_rems >= TWO_COLUMNS {
            2
        } else {
            1
        };
        let gap = window.pixel_snap(rem(8.).to_pixels(window.rem_size()));
        Self(CardGrid::fit(width, f32::from(gap), columns))
    }

    pub fn render(
        self,
        count: usize,
        window: &Window,
        build: impl Fn(&VisibleRows, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> Div {
        let grid = self.0;
        let height = rem(CARD_HEIGHT).to_pixels(window.rem_size());
        let heights = std::iter::repeat_n(height, count.div_ceil(usize::from(grid.columns)));
        div()
            .w_full()
            .child(grid.visible_rows_with_row_gap(count, heights, px(grid.gap), build))
    }
}

pub struct UserCard<'a> {
    id: ElementId,
    name: SharedString,
    avatar: Option<&'a String>,
    subtitle: Option<SharedString>,
    badges: Vec<AnyElement>,
    live: bool,
    palette: Palette,
}

impl FluentBuilder for UserCard<'_> {}

impl<'a> UserCard<'a> {
    pub const HOVER_GROUP: &str = "user-card";

    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>, palette: Palette) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            avatar: None,
            subtitle: None,
            badges: Vec::new(),
            live: false,
            palette,
        }
    }

    pub fn avatar(mut self, avatar: Option<&'a String>) -> Self {
        self.avatar = avatar;
        self
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badges.push(badge.into_any_element());
        self
    }

    pub fn live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }

    pub fn link(
        self,
        actions: impl IntoElement,
        open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        self.frame(cx)
            .px_3()
            .role(Role::Link)
            .aria_label(self.name.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .on_click(open)
            .child(self.identity(window))
            .child(
                div()
                    .id("user-card-actions")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(actions),
            )
    }

    pub fn selectable(
        self,
        checkbox: Checkbox,
        selected: bool,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        self.frame(cx)
            .when(selected, |card| card.bg(self.palette.accent_fill(0.10)))
            .child(
                checkbox
                    .size_full()
                    .items_center()
                    .px_3()
                    .accessibility_label(format!("选择 {}", self.name))
                    .checked(selected)
                    .child(self.identity(window)),
            )
    }

    fn frame(&self, cx: &App) -> Stateful<Div> {
        let neutral = if cx.theme().is_dark() { white() } else { black() };
        let accent = rgb(self.palette.accent);
        div()
            .id(self.id.clone())
            .group(Self::HOVER_GROUP)
            .flex()
            .items_center()
            .min_w_0()
            .h(rem(CARD_HEIGHT))
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(neutral.opacity(0.07 * self.palette.interface_alpha()))
            .bg(neutral.opacity(0.02 * self.palette.interface_alpha()))
            .hover(move |card| card.border_color(neutral.opacity(0.16)).bg(neutral.opacity(0.04)))
            .focus_visible(move |card| card.border_color(accent))
    }

    fn identity(self, window: &Window) -> Div {
        let diameter = rem(44.).to_pixels(window.rem_size());
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(ui_account::avatar(self.avatar, diameter, self.palette))
                    .when(self.live, |avatar| {
                        avatar.child(
                            div()
                                .absolute()
                                .right_0()
                                .bottom_0()
                                .size(rem(10.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(self.palette.surface))
                                .bg(rgb(self.palette.danger.ink))
                                .id("user-card-live")
                                .aria_label("直播中"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.name),
                            )
                            .children(self.badges),
                    )
                    .children(self.subtitle.map(|subtitle| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(self.palette.muted))
                            .when(self.palette.has_wallpaper(), |text| {
                                text.font_weight(FontWeight::MEDIUM)
                            })
                            .child(subtitle)
                    })),
            )
    }
}
