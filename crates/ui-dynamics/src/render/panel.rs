use app_core::dynamics::{DYNAMIC_REPORT_REASONS, DetailTarget, Reaction};
use gpui_kit::{
    Context, Div, ObjectFit,
    component::{
        Disableable, Selectable,
        button::{Button, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
    rgb,
};

use ui_core::snapshot::Load;
use crate::{
    DynamicsEvent, DynamicsView, Pages, Screen,
    actions::{Panel, ReactionKind, vote_ended},
};
use ui_kit::ui;

use super::{flow, heading};

impl DynamicsView {
    pub(super) fn reaction_row(&self, index: usize, reaction: &Reaction, cx: &Context<Self>) -> Div {
        let uid = reaction.person.id;
        self.section()
            .child(
                flow()
                    .child(self.avatar(Some(&reaction.person)))
                    .child(
                        Button::new(("dynamic-reactor", index))
                            .ghost()
                            .label(reaction.person.name.clone())
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(DynamicsEvent::User(uid)))),
                    )
                    .children((!reaction.action.is_empty()).then(|| self.muted(reaction.action.clone())))
                    .children(reaction.post.map(|id| {
                        Button::new(("dynamic-reaction-post", index))
                            .ghost()
                            .label("查看转发")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(DynamicsEvent::Open(Screen::Post(DetailTarget::Dynamic(id))))
                            }))
                    })),
            )
            .children(reaction.text.as_ref().map(|text| div().child(text.clone())))
    }

    pub(super) fn reaction_status(
        &self,
        kind: ReactionKind,
        people: &Pages<Reaction>,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(people.error.as_ref().map(|error| self.muted(error.error.to_string())))
            .when(people.request.is_some(), |body| body.child(self.muted("正在加载…")))
            .when(people.loaded && people.rows.is_empty() && people.next.is_none(), |body| {
                body.child(ui::notice(self.palette, "暂无记录", None))
            })
            .when(
                people.request.is_none() && (people.next.is_some() || people.error.is_some()),
                |body| {
                    let append = people
                        .error
                        .as_ref()
                        .map_or(people.next.is_some(), |error| error.append);
                    body.child(
                        Button::new("dynamic-reactions-next")
                            .label(if people.error.is_some() {
                                "重试"
                            } else {
                                "继续加载"
                            })
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.load_reactions(kind, append, cx)),
                            ),
                    )
                },
            )
    }

    pub(super) fn panel(&self, panel: &Panel, cx: &Context<Self>) -> Div {
        let busy = self.work.is_some();
        match panel {
            Panel::Folded(items) => match items {
                Load::Loading => ui::notice(self.palette, "正在加载折叠动态…", None),
                Load::Failed(error) => {
                    ui::notice(self.palette, "无法加载折叠动态", Some(&error.to_string()))
                }
                Load::Ready(items) => {
                    let mut visible = items.iter().filter(|post| self.allows_post(post)).peekable();
                    if visible.peek().is_none() {
                        return ui::notice(self.palette, "暂无动态", None);
                    }
                    div().flex().flex_col().gap_3().children(visible.map(|post| {
                        let id = post.id;
                        self.section()
                            .child(heading(
                                post.author
                                    .as_ref()
                                    .map_or_else(|| "动态".into(), |author| author.name.clone()),
                            ))
                            .child(self.post_content(post.content(), false, self.reading_width(), cx))
                            .child(
                                Button::new(format!("dynamic-folded-detail-{}", id.0))
                                    .ghost()
                                    .label("详情")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(DynamicsEvent::Open(Screen::Post(
                                            DetailTarget::Dynamic(id),
                                        )))
                                    })),
                            )
                    }))
                }
            },
            Panel::Report { reason, details, .. } => self
                .section()
                .child(heading("选择举报原因"))
                .child(flow().children(DYNAMIC_REPORT_REASONS.iter().map(|&(code, label)| {
                    Button::new(("dynamic-report-reason", code as usize))
                        .ghost()
                        .label(label)
                        .selected(*reason == Some(code))
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(Panel::Report { reason, .. }) = &mut view.panel {
                                *reason = Some(code);
                                cx.notify();
                            }
                        }))
                })))
                .child(Input::new(details).accessibility_id("dynamic-report-detail"))
                .child(
                    flow()
                        .justify_end()
                        .child(
                            Button::new("dynamic-report-local-block")
                                .label("本地屏蔽")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.block_report_author(window, cx)
                                })),
                        )
                        .child(
                            Button::new("dynamic-send-report")
                                .primary()
                                .label("提交举报")
                                .disabled(busy || reason.is_none())
                                .on_click(
                                    cx.listener(|view, _, window, cx| view.submit_report(window, cx)),
                                ),
                        ),
                ),
            Panel::Vote { details, selected, .. } => match details {
                Load::Loading => ui::notice(self.palette, "正在加载投票…", None),
                Load::Failed(error) => {
                    ui::notice(self.palette, "无法加载投票", Some(&error.to_string())).child(
                        Button::new("dynamic-retry-vote")
                            .label("重试")
                            .on_click(cx.listener(|view, _, _, cx| view.load_vote(cx))),
                    )
                }
                Load::Ready(vote) => {
                    let voted = !vote.selected.is_empty();
                    let ended = vote_ended(vote);
                    let closed = voted || ended;
                    let summary = if ended {
                        "投票已结束".into()
                    } else if voted {
                        "你已参与投票".into()
                    } else if vote.max_choices == 1 {
                        "单选".into()
                    } else {
                        format!("最多可选 {} 项", vote.max_choices)
                    };
                    self.section()
                        .child(heading(vote.title.clone()))
                        .child(self.muted(summary))
                        .children(
                            vote.ends_at
                                .and_then(|end| chrono::DateTime::from_timestamp(end, 0))
                                .map(|end| {
                                    self.muted(format!(
                                        "截止 {}",
                                        end.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                                    ))
                                }),
                        )
                        .children(vote.options.iter().map(|option| {
                            let id = option.id;
                            let marked = vote.selected.contains(&id) || selected.contains(&id);
                            let text = option.count.map_or_else(
                                || option.text.clone(),
                                |count| format!("{} · {} 票", option.text, count),
                            );
                            div()
                                .rounded_md()
                                .border_1()
                                .border_color(if marked {
                                    rgb(self.palette.accent)
                                } else {
                                    self.palette.panel_border()
                                })
                                .px_2()
                                .py_2()
                                .child(
                                    flow()
                                        .child(
                                            Button::new(format!("dynamic-choice-{id}"))
                                                .ghost()
                                                .label(text)
                                                .selected(marked)
                                                .disabled(closed || busy)
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.toggle_choice(id, cx)
                                                })),
                                        )
                                        .children(option.image.as_ref().map(|image| {
                                            div()
                                                .size(ui::rem(104.))
                                                .overflow_hidden()
                                                .rounded_md()
                                                .child(ui::cover(Some(image), ObjectFit::Contain))
                                        })),
                                )
                        }))
                        .when(!closed, |body| {
                            body.child(
                                flow().justify_end().child(
                                    Button::new("dynamic-cast-vote")
                                        .primary()
                                        .label("提交投票")
                                        .disabled(selected.is_empty() || busy)
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.submit_vote(window, cx)
                                        })),
                                ),
                            )
                        })
                }
            },
        }
    }
}
