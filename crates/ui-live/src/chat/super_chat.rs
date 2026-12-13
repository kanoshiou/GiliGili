use std::{num::NonZeroU64, time::SystemTime};

use app_core::live_events::SuperChat;
use gpui_kit::{
    Context, Div, FontWeight, Hsla,
    assets::IconName,
    component::{
        Disableable, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_kit::ui;

use super::{super::messages::SuperChatTime, LiveView};

#[derive(Clone, Copy)]
pub(super) struct Selection {
    id: NonZeroU64,
    expanded: bool,
}

impl LiveView {
    pub(super) fn super_chat_strip(&self, cx: &Context<Self>) -> Option<Div> {
        let now = SystemTime::now();
        let mut chats = self.visible_chats(now).rev().collect::<Vec<_>>();
        chats.sort_by_key(|chat| chat.expires_at <= now);
        let first = *chats.first()?;
        let selection = self.chat.session.super_chat;
        let index = selection
            .and_then(|selection| chats.iter().position(|chat| chat.id == selection.id))
            .unwrap_or_default();
        let chat = chats.get(index).copied().unwrap_or(first);
        let expanded = selection.is_some_and(|selection| selection.id == chat.id && selection.expanded);
        let time = SuperChatTime::remaining(chat, now);
        let remaining = time.as_ref().map_or_else(|| "已结束".into(), SuperChatTime::label);
        let price = format!("¥{}", ui::grouped_count(u64::from(chat.price)));
        let palette = self.palette;
        let ink: Hsla = rgb(if time.is_some() {
            palette.warning.ink
        } else {
            palette.muted
        })
        .into();
        let tint: Hsla = if time.is_some() {
            rgb(palette.warning.tint).opacity(palette.interface_alpha())
        } else {
            palette.subtle_fill()
        }
        .into();
        let divider =
            Hsla::from(palette.panel_border()).blend(ink.opacity(0.24 * palette.interface_alpha()));
        let id = chat.id;
        let trigger = Button::new("live-super-chat")
            .small()
            .flex_1()
            .flex_shrink_1()
            .min_w_0()
            .border_1()
            .border_color(divider)
            .rounded(px(6.))
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(tint)
                    .foreground(ink)
                    .hover(tint.blend(ink.opacity(0.07)))
                    .active(tint.blend(ink.opacity(0.12))),
            )
            .accessibility_label(format!("醒目留言，{price}，{}，{remaining}", chat.author))
            .aria_expanded(expanded)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_super_chat(id, !expanded, cx);
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .font_features(ui::tabular_numbers())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(price),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(chat.author.clone()))
                    .child(div().flex_none().font_features(ui::tabular_numbers()).child(remaining))
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(12.)),
                    ),
            );
        let previous = index.checked_sub(1).map(|index| chats[index].id);
        let next = chats.get(index + 1).map(|chat| chat.id);
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(palette.panel_border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(trigger)
                        .when(chats.len() > 1, |row| {
                            row.child(super_chat_navigation(
                                "live-super-chat-prev",
                                IconName::ChevronLeft,
                                "上一条醒目留言",
                                previous,
                                cx,
                            ))
                            .child(super_chat_navigation(
                                "live-super-chat-next",
                                IconName::ChevronRight,
                                "下一条醒目留言",
                                next,
                                cx,
                            ))
                        }),
                )
                .children(expanded.then(|| self.super_chat_detail(chat, cx))),
        )
    }

    fn select_super_chat(&mut self, id: NonZeroU64, expanded: bool, cx: &mut Context<Self>) {
        self.chat.session.super_chat = Some(Selection { id, expanded });
        cx.notify();
    }

    fn super_chat_detail(&self, chat: &SuperChat, cx: &Context<Self>) -> Div {
        let save = chat.clone();
        let scale = f32::from(self.prefs.live_display.super_chat_scale) / 100.;
        div()
            .flex()
            .items_start()
            .gap_1()
            .pl_2()
            .child(
                div()
                    .id("live-super-chat-content")
                    .flex_1()
                    .min_w_0()
                    .max_h(px(80.))
                    .overflow_y_scroll()
                    .py_1()
                    .text_size(px(14. * scale))
                    .whitespace_normal()
                    .child(chat.message.clone()),
            )
            .child(
                ui::page::icon_button("live-super-chat-save", IconName::Download, "保存留言图片")
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.export_chat(save.clone(), window, cx)
                    })),
            )
    }
}

fn super_chat_navigation(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    target: Option<NonZeroU64>,
    cx: &Context<LiveView>,
) -> Button {
    ui::page::icon_button(id, icon, label)
        .size(px(22.))
        .disabled(target.is_none())
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Some(target) = target {
                view.select_super_chat(target, false, cx);
            }
        }))
}
