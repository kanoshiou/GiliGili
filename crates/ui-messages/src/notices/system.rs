use app_core::messages::{MessageTarget, Notification, SystemNoticeSegment};
use gpui_kit::{
    Context, FontWeight, IntoElement, assets::IconName, component::Icon, div, prelude::*, px, rgb,
};

use ui_kit::ui;

use super::{MessagesView, NoticeTools, short_notice_time};

impl MessagesView {
    pub(crate) fn system_body(
        &self,
        segments: &[SystemNoticeSegment],
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut text = String::new();
        let mut links = Vec::new();
        for segment in segments {
            match segment {
                SystemNoticeSegment::Unavailable(label) => {
                    text.push_str(label);
                    text.push_str("（链接不可用）");
                }
                SystemNoticeSegment::Text(plain) => text.push_str(plain),
                SystemNoticeSegment::Link { label, target } => {
                    let start = text.len();
                    let name = label.trim_end_matches('>').trim_end();
                    text.push_str(if name.is_empty() { label } else { name });
                    if matches!(target, MessageTarget::Web(_)) {
                        text.push_str(" ↗");
                    }
                    links.push((start..text.len(), target.clone()));
                }
            }
        }
        self.linked_text("system-notice-links", text, Vec::new(), links, cx)
    }

    pub(super) fn system_notice(
        &self,
        index: usize,
        divider: bool,
        notice: &Notification,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let title = notice.title.trim();
        let palette = self.palette;
        let (icon, foreground, background) = system_icon(title, palette);
        let mut buttons = Vec::new();
        if let Some(target) = notice.target.clone() {
            buttons.push(
                ui::page::icon_button("open-system-notice", IconName::ExternalLink, "打开原文")
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_target(&target, window, cx);
                    })),
            );
        }
        buttons.push(self.notice_delete_button(notice, cx));
        let body = div()
            .text_size(px(14.))
            .line_height(px(22.4))
            .text_color(rgb(palette.ink).opacity(0.88))
            .when(notice.system_segments.is_empty(), |body| body.child(notice.content.clone()))
            .when(!notice.system_segments.is_empty(), |body| {
                body.child(self.system_body(&notice.system_segments, cx))
            });

        div()
            .id(("notification", index))
            .group("notice-row")
            .flex()
            .items_start()
            .gap_3()
            .px_2()
            .py_3()
            .when(divider, |row| row.border_b_1().border_color(palette.panel_border()))
            .hover(move |row| row.bg(palette.hover_fill().opacity(0.42)))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(rgb(background).opacity(palette.interface_alpha()))
                    .text_color(rgb(foreground))
                    .child(Icon::empty().path(icon).size(px(16.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .min_h(px(24.))
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_x_2()
                                    .when(!title.is_empty(), |header| {
                                        header.child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(title.to_owned()),
                                        )
                                    })
                                    .when(!notice.timestamp.is_empty(), |header| {
                                        let time = short_notice_time(&notice.timestamp);
                                        header.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(palette.muted))
                                                .font_features(ui::tabular_numbers())
                                                .child(if title.is_empty() {
                                                    time.to_owned()
                                                } else {
                                                    format!("· {time}")
                                                }),
                                        )
                                    }),
                            )
                            .child(NoticeTools { buttons }),
                    )
                    .when(!notice.content.trim().is_empty(), |row| row.child(body)),
            )
    }
}

fn system_icon(title: &str, palette: ui::Palette) -> (&'static str, u32, u32) {
    let contains = |terms: &[&str]| terms.iter().any(|term| title.contains(term));
    if contains(&["举报反馈", "举报结果", "举报处理", "政策", "公告"]) {
        ("iconoir/bell.svg", palette.muted, palette.hover)
    } else if contains(&["违规", "警告", "处罚", "封禁"]) {
        ("iconoir/warning-triangle.svg", palette.warning.ink, palette.warning.tint)
    } else if contains(&["奖励", "邀请码"]) {
        ("iconoir/star.svg", palette.success.ink, palette.success.tint)
    } else if contains(&["通过", "成功", "试炼"]) {
        ("iconoir/check-circle.svg", palette.success.ink, palette.success.tint)
    } else {
        ("iconoir/bell.svg", palette.muted, palette.hover)
    }
}
