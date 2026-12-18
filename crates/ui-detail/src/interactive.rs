use ui_core::network::{Priority, ReadExecutor};
use std::num::NonZeroU64;

use gpui_kit::{Context, Div, Task, Window, div, prelude::*, rgb};

use app_core::{
    RequestError,
    interactive::{Graph, Node, Timing, Variables},
    links::Bvid,
};

use ui_core::snapshot::Load;
use ui_core::playback::{PlaybackWindow, update_in_owner_window};
use ui_kit::ui;
use media_core::playback::{Command, Phase, Start, Status};

use super::{DetailView, Playback};

#[derive(Default)]
pub(super) struct InteractiveState {
    current: Option<InteractiveNode>,
    request: Option<Task<()>>,
}

struct InteractiveNode {
    graph: Graph,
    node: Node,
    cid: NonZeroU64,
    variables: Variables,
    prompt: Option<Prompt>,
    failure: Option<(usize, RequestError)>,
}

struct Prompt {
    question: usize,
    deadline: Option<f64>,
    waiting: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct PromptPresentation {
    question: usize,
    waiting: bool,
    remaining: Option<u64>,
}

fn remaining_seconds(deadline: f64, position: f64) -> u64 {
    (deadline - position).max(0.).ceil() as u64
}

impl InteractiveState {
    pub(super) fn presentation(&self, position: f64) -> Option<PromptPresentation> {
        let prompt = self.current.as_ref()?.prompt.as_ref()?;
        Some(PromptPresentation {
            question: prompt.question,
            waiting: prompt.waiting,
            remaining: prompt.deadline.map(|deadline| remaining_seconds(deadline, position)),
        })
    }

    pub(super) fn active_cid(&self) -> Option<NonZeroU64> {
        self.current.as_ref().map(|current| current.cid)
    }

    pub(super) fn active_title(&self) -> Option<&str> {
        self.current
            .as_ref()
            .map(|current| current.node.title.trim())
            .filter(|title| !title.is_empty())
    }
}

impl InteractiveNode {
    fn new(graph: Graph, node: Node, cid: NonZeroU64, mut variables: Variables) -> Self {
        node.load_variables(&mut variables);
        Self {
            graph,
            node,
            cid,
            variables,
            prompt: None,
            failure: None,
        }
    }

    fn next_question(&self, status: &Status) -> Option<(usize, Timing)> {
        let ended = status.phase == Phase::Ended;
        self.node
            .questions()
            .iter()
            .enumerate()
            .filter_map(|(index, question)| {
                let timing = question.timing(status.duration);
                let start = match timing {
                    Timing::End { .. } if ended => status.duration,
                    Timing::End { .. } => return None,
                    Timing::Pause { start } | Timing::Timed { start, .. } => start,
                };
                (status.position >= start && question.choices(&self.variables).next().is_some())
                    .then_some((start, index, timing))
            })
            .min_by(|left, right| left.0.total_cmp(&right.0))
            .map(|(_, index, timing)| (index, timing))
    }
}

impl DetailView {
    pub(super) fn play_interactive(
        &mut self,
        bvid: Bvid,
        cid: NonZeroU64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.interaction.request.is_some() {
            return;
        }
        if let Some(current) = &mut self.interaction.current {
            let cid = current.cid;
            current.prompt = None;
            current.failure = None;
            self.play_media(bvid, cid, Start::default(), window, cx);
            return;
        }
        let start = match &self.detail {
            Load::Ready(video) => video.start.as_ref().ok().and_then(|start| start.position.time()),
            _ => None,
        };
        self.playback = Playback::Resolving(Start::default());
        window.focus(&self.focus, cx);
        let api = self.api.clone();
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        let mut owner = PlaybackWindow::new(window, cx);
        self.interaction.request = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn_read(Priority::Playback, async move {
                    api.interactive()
                        .interaction(bvid, cid, identity.cookie(&api)?.as_ref())
                })
                .await;
            owner.reattach(cx).await;
            let _ = update_in_owner_window(&view, cx, |view, window, cx| {
                view.interaction.request = None;
                match result {
                    Ok((graph, node)) => {
                        let bvid = graph.bvid.clone();
                        view.interaction.current =
                            Some(InteractiveNode::new(graph, node, cid, Variables::default()));
                        view.play_media(bvid, cid, Start { position: start, paused: false }, window, cx);
                    }
                    Err(error) => {
                        view.end_startup(media_core::playback::StartupStage::PlaybackFailed);
                        view.playback = Playback::failed(error);
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn interaction_waiting(&self) -> bool {
        self.interaction.request.is_some()
            || self.interaction.current.as_ref().is_some_and(|current| {
                current.failure.is_some() || current.prompt.as_ref().is_some_and(|prompt| prompt.waiting)
            })
    }

    pub(super) fn handle_interaction_status(
        &mut self,
        status: &Status,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.interaction_waiting() {
            return true;
        }
        let Some(current) = &mut self.interaction.current else {
            return false;
        };
        if status.duration <= 0. || status.confirmed_position.is_none() {
            return false;
        }
        let Some((question, timing)) = current.next_question(status) else {
            current.prompt = None;
            return false;
        };
        let options = &current.node.questions()[question];
        let has_buttons = options.choices(&current.variables).any(|(_, choice)| choice.visible());
        let (deadline, automatic) = match timing {
            Timing::End { automatic } => (None, automatic || !has_buttons),
            Timing::Pause { .. } => (None, !has_buttons),
            Timing::Timed { deadline, .. } => {
                (Some(deadline), status.phase == Phase::Ended || status.position >= deadline)
            }
        };
        current.prompt = Some(Prompt {
            question,
            deadline,
            waiting: deadline.is_none() || automatic,
        });
        if automatic {
            if let Some(index) = options.default_choice(&current.variables) {
                self.choose_interaction(question, index, window, cx);
            }
        } else if matches!(timing, Timing::Pause { .. }) && status.phase != Phase::Ended {
            self.pause_interaction();
        }
        true
    }

    fn pause_interaction(&self) {
        if let Playback::Active { player, .. } = &self.playback {
            player.send(Command::SetPaused(true));
        }
    }

    fn choose_interaction(
        &mut self,
        question: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.interaction.request.is_some() {
            return;
        }
        let Some(current) = &mut self.interaction.current else {
            return;
        };
        if current.prompt.as_ref().is_none_or(|prompt| prompt.question != question) {
            return;
        }
        let Some(choice) = current.node.questions()[question].choices.get(index) else {
            return;
        };
        let Some(destination) = choice.destination().filter(|_| choice.available(&current.variables))
        else {
            return;
        };
        let Some(variables) = choice.apply(&current.variables) else {
            current.failure =
                Some((index, RequestError::Unavailable("无法应用此选项的互动设置。".into())));
            self.pause_interaction();
            cx.notify();
            return;
        };

        current.failure = None;
        let graph = current.graph.clone();
        self.pause_interaction();
        let api = self.api.clone();
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        let mut owner = PlaybackWindow::new(window, cx);
        self.interaction.request = Some(cx.spawn_in(window, async move |view, cx| {
            let (graph, result) = cx
                .background_executor()
                .spawn_read(Priority::Playback, async move {
                    let result = identity.cookie(&api).and_then(|cookie| {
                        api.interactive().interaction_node(
                            &graph,
                            Some(destination.edge),
                            cookie.as_ref(),
                        )
                    });
                    (graph, result)
                })
                .await;
            owner.reattach(cx).await;
            let _ = update_in_owner_window(&view, cx, |view, window, cx| {
                view.interaction.request = None;
                match result {
                    Ok(node) => {
                        let bvid = graph.bvid.clone();
                        view.interaction.current =
                            Some(InteractiveNode::new(graph, node, destination.cid, variables));
                        view.play_media(bvid, destination.cid, Start::default(), window, cx);
                    }
                    Err(error) => {
                        if let Some(current) = &mut view.interaction.current {
                            current.failure = Some((index, error));
                        }
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn interaction_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let current = self.interaction.current.as_ref()?;
        let wrap = div().absolute().left_3().right_3().bottom_3().flex().justify_center();
        let panel = div()
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .p_3()
            .bg(rgb(self.palette.player().surface))
            .text_color(rgb(self.palette.player().ink));
        if self.interaction.request.is_some() {
            return Some(wrap.child(panel.child("正在加载剧情分支…")));
        }

        let prompt = current.prompt.as_ref()?;
        let question_index = prompt.question;
        let question = &current.node.questions()[question_index];
        let title = match question.title.trim() {
            "" => "选择剧情分支",
            title => title,
        };
        let countdown = match (&self.playback, prompt.deadline) {
            (Playback::Active { status, .. }, Some(deadline)) if current.failure.is_none() => {
                Some(format!("剩余 {} 秒", remaining_seconds(deadline, status.position)))
            }
            _ => None,
        };
        let retry = current
            .failure
            .as_ref()
            .and_then(|(index, failure)| failure.can_retry().then_some(*index));
        let choices = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(
                question
                    .choices(&current.variables)
                    .filter(|(_, choice)| choice.visible())
                    .map(|(index, choice)| {
                        let fallback = format!("选项 {}", index + 1);
                        let label = match choice.label.trim() {
                            "" => &fallback,
                            label => label,
                        };
                        ui::button(("interactive-choice", index), label, true).on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.choose_interaction(question_index, index, window, cx);
                            },
                        ))
                    }),
            )
            .children(retry.map(|index| {
                ui::button("interactive-retry", "重试", false).on_click(cx.listener(
                    move |view, _, window, cx| {
                        view.choose_interaction(question_index, index, window, cx);
                    },
                ))
            }));
        Some(
            wrap.child(
                panel
                    .child(div().text_sm().child(title.to_owned()))
                    .children(countdown.map(|text| div().text_sm().child(text)))
                    .children(current.failure.as_ref().map(|(_, error)| {
                        div()
                            .text_sm()
                            .text_color(rgb(self.palette.player().muted))
                            .child(error.to_string())
                    }))
                    .child(choices),
            ),
        )
    }
}
