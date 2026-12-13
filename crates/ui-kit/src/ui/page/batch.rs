use gpui_kit::{
    AnyElement, App, IntoElement, RenderOnce, Window,
    assets::IconName,
    component::{
        button::{Button, ButtonCustomVariant, ButtonVariants},
        checkbox::Checkbox,
        Sizable,
    },
    div,
    prelude::*,
    px, rems, rgb,
};

use super::{Palette, selection_count, toolbar};
use crate::ui::browse::section_divider;

#[derive(IntoElement)]
pub struct BatchBar {
    palette: Palette,
    select_all: Checkbox,
    count: usize,
    actions: Vec<AnyElement>,
    remove: Option<Button>,
    done: Button,
}

impl BatchBar {
    pub fn new(palette: Palette, select_all: Checkbox, count: usize, done: Button) -> Self {
        Self {
            palette,
            select_all,
            count,
            actions: Vec::new(),
            remove: None,
            done,
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn remove(mut self, remove: Button) -> Self {
        self.remove = Some(remove);
        self
    }
}

impl RenderOnce for BatchBar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let muted = rgb(self.palette.muted);
        let separator = || {
            div()
                .flex_none()
                .w(px(1.))
                .h(rems(0.875))
                .bg(self.palette.panel_border())
        };
        let separate_remove = !self.actions.is_empty() && self.remove.is_some();
        let separate_done = self.remove.is_some();
        section_divider(toolbar(), self.palette)
            .w_full()
            .justify_between()
            .px_2()
            .py_1()
            .child(
                toolbar()
                    .child(self.select_all)
                    .child(div().text_color(muted).child("·"))
                    .child(selection_count(self.count).text_color(muted).whitespace_nowrap()),
            )
            .child(
                toolbar()
                    .ml_auto()
                    .min_w_0()
                    .justify_end()
                    .children(self.actions)
                    .children(separate_remove.then(separator))
                    .children(self.remove)
                    .children(separate_done.then(separator))
                    .child(self.done),
            )
    }
}

pub fn batch_action(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id).small().secondary().icon(icon).label(label)
}

pub fn batch_remove(id: &'static str, label: &'static str, palette: Palette, cx: &App) -> Button {
    let danger = rgb(palette.danger.ink);
    Button::new(id).small().icon(IconName::Trash).label(label).custom(
        ButtonCustomVariant::new(cx)
            .foreground(danger.into())
            .color(danger.opacity(0.06).into())
            .hover(danger.opacity(0.14).into())
            .active(danger.opacity(0.20).into()),
    )
}

pub fn batch_done(id: &'static str) -> Button {
    Button::new(id).small().ghost().label("完成")
}
