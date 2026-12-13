use std::collections::HashSet;

use app_core::{
    comments::Emote,
    dynamics::{Person, Segment, Topic},
};
use gpui_kit::{
    AnyElement, AppContext, Context, Div, Entity, FocusHandle, ObjectFit, Subscription, Task, Window,
    assets::IconName,
    base::input::{InputEvent, InputState},
    component::{
        Disableable, Selectable,
        button::{Button, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
    px,
};

use super::{ComposeMode, ComposerView, caption, flow, icon_button};
use ui_core::snapshot::Load;
use ui_kit::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Emotes,
    People,
    Topics,
}

impl Kind {
    fn control(self) -> (&'static str, &'static str, IconName) {
        match self {
            Self::Emotes => ("dynamic-picker-emotes", "表情", IconName::FaceSlightlySmiling),
            Self::People => ("dynamic-picker-people", "@ 用户", IconName::AtSign),
            Self::Topics => ("dynamic-picker-topics", "选择话题", IconName::Hash),
        }
    }
}

pub(super) struct Triggers {
    emotes: FocusHandle,
    people: FocusHandle,
    topics: FocusHandle,
}

impl Triggers {
    pub(super) fn new(cx: &Context<ComposerView>) -> Self {
        Self {
            emotes: cx.focus_handle(),
            people: cx.focus_handle(),
            topics: cx.focus_handle(),
        }
    }

    fn for_kind(&self, kind: Kind) -> &FocusHandle {
        match kind {
            Kind::Emotes => &self.emotes,
            Kind::People => &self.people,
            Kind::Topics => &self.topics,
        }
    }
}

enum Choices {
    Emotes(Vec<Emote>),
    People(Vec<Person>),
    Topics(Vec<Topic>),
}

pub(super) struct Picker {
    kind: Kind,
    input: Option<Entity<InputState>>,
    choices: Load<Choices>,
    lookup: Option<Task<()>>,
    _input_events: Option<Subscription>,
}

impl ComposerView {
    pub(super) fn picker_button(&self, kind: Kind, cx: &Context<Self>) -> Button {
        let (id, label, icon) = kind.control();
        let open = self.picker.as_ref().is_some_and(|picker| picker.kind == kind);
        icon_button(id, icon, label)
            .track_focus(self.picker_triggers.for_kind(kind))
            .aria_expanded(open)
            .selected(open)
            .disabled(self.is_submitting())
            .on_click(cx.listener(move |view, _, window, cx| view.toggle_picker(kind, window, cx)))
    }

    pub(super) fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.picker.take() else {
            return false;
        };
        window.focus(self.picker_triggers.for_kind(picker.kind), cx);
        cx.notify();
        true
    }

    fn toggle_picker(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.as_ref().is_some_and(|picker| picker.kind == kind) {
            self.dismiss_picker(window, cx);
            return;
        }
        let placeholder = match kind {
            Kind::People => Some("搜索用户名"),
            Kind::Topics => Some("搜索话题"),
            Kind::Emotes => None,
        };
        if placeholder.is_none() {
            window.focus(self.picker_triggers.for_kind(kind), cx);
        }
        let input = placeholder.map(|placeholder| {
            cx.new(|cx| {
                let input = InputState::new(window, cx).placeholder(placeholder);
                input.focus(window, cx);
                input
            })
        });
        let input_events = input.as_ref().map(|input| {
            cx.subscribe(input, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.lookup_picker(cx);
                }
            })
        });
        self.picker = Some(Picker {
            kind,
            input,
            choices: Load::Loading,
            lookup: None,
            _input_events: input_events,
        });
        self.lookup_picker(cx);
    }

    fn lookup_picker(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let keyword = picker
            .input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .filter(|keyword| !keyword.is_empty());
        let kind = picker.kind;
        let api = self.api.clone();
        let cookie = self.cookie.clone();
        picker.choices = Load::Loading;
        picker.lookup = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match kind {
                        Kind::Emotes => {
                            api.comments().comment_emotes(Some(&cookie)).map(Choices::Emotes)
                        }
                        Kind::People => api
                            .dynamic_feed()
                            .dynamic_mentions(keyword.as_deref(), Some(&cookie))
                            .map(Choices::People),
                        Kind::Topics => api
                            .dynamic_feed()
                            .dynamic_topics(keyword.as_deref(), Some(&cookie))
                            .map(Choices::Topics),
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                let Some(picker) = view.picker.as_mut().filter(|picker| picker.kind == kind) else {
                    return;
                };
                picker.lookup.take();
                picker.choices = result.into();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn insert_segment(&mut self, segment: Segment, window: &mut Window, cx: &mut Context<Self>) {
        match self.body.insert(segment, window, cx) {
            Ok(()) => {
                self.picker = None;
                self.message = None;
                cx.notify();
            }
            Err(error) => self.set_message(format!("无法插入正文。{error}"), cx),
        }
    }

    fn choose_topic(&mut self, topic: Topic, window: &mut Window, cx: &mut Context<Self>) {
        self.topic = Some(topic);
        self.picker = None;
        self.body.input().update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }
}

impl Picker {
    pub(super) fn is_composing(&self, cx: &Context<ComposerView>) -> bool {
        self.input.as_ref().is_some_and(|input| input.read(cx).is_composing())
    }

    pub(super) fn render(&self, view: &ComposerView, cx: &Context<ComposerView>) -> Div {
        let prime = match (&view.mode, self.kind) {
            (ComposeMode::Repost(post), Kind::People) => post.author.as_ref(),
            (ComposeMode::Edit(post), Kind::People) => {
                post.original.as_ref().and_then(|post| post.author.as_ref())
            }
            _ => None,
        };
        let busy = view.is_submitting();
        let palette = view.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .bg(palette.field_fill())
            .when_some(self.input.as_ref(), |panel, input| {
                panel.child(
                    flow().child(Input::new(input).w(px(220.)).disabled(busy)).child(
                        Button::new("dynamic-picker-search")
                            .secondary()
                            .label("查找")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| view.lookup_picker(cx))),
                    ),
                )
            })
            .when_some(prime, |panel, person| {
                panel.child(
                    flow()
                        .child(caption("转发对象", palette))
                        .child(person_button(person, busy, cx)),
                )
            })
            .child(match &self.choices {
                Load::Loading => caption("正在加载…", palette).into_any_element(),
                Load::Failed(error) => flow()
                    .child(caption(&error.to_string(), palette))
                    .child(
                        Button::new("dynamic-picker-retry")
                            .secondary()
                            .label("重试")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| view.lookup_picker(cx))),
                    )
                    .into_any_element(),
                Load::Ready(choices) => self.render_choices(choices, prime, view, cx),
            })
    }

    fn render_choices(
        &self,
        choices: &Choices,
        prime: Option<&Person>,
        view: &ComposerView,
        cx: &Context<ComposerView>,
    ) -> AnyElement {
        let busy = view.is_submitting();
        let palette = view.palette;
        let buttons = match choices {
            Choices::Emotes(emotes) => {
                if emotes.is_empty() {
                    return caption("暂无可用表情", palette).into_any_element();
                }
                flow().children(emotes.iter().enumerate().map(|(index, emote)| {
                    let choice = Segment::Emoji {
                        token: emote.token.clone(),
                        url: Some(emote.url.clone()),
                    };
                    Button::new(("dynamic-emote", index))
                        .ghost()
                        .disabled(busy)
                        .accessibility_label(emote.label.clone())
                        .tooltip(emote.label.clone())
                        .child(
                            div()
                                .size(px(28.))
                                .child(ui::cover(Some(&emote.url), ObjectFit::Contain)),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.insert_segment(choice.clone(), window, cx)
                        }))
                }))
            }
            Choices::People(people) => {
                if people.is_empty() && prime.is_none() {
                    return caption("暂无匹配的用户", palette).into_any_element();
                }
                let mut seen: HashSet<_> = prime.into_iter().map(|person| person.id).collect();
                flow().children(
                    people
                        .iter()
                        .filter(|person| seen.insert(person.id))
                        .map(|person| person_button(person, busy, cx)),
                )
            }
            Choices::Topics(topics) => {
                if topics.is_empty() {
                    return caption("暂无匹配的话题", palette).into_any_element();
                }
                flow().children(topics.iter().map(|topic| {
                    let choice = topic.clone();
                    Button::new(("dynamic-topic-choice", topic.id.get() as usize))
                        .secondary()
                        .label(format!("#{}#", topic.name))
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.choose_topic(choice.clone(), window, cx)
                        }))
                }))
            }
        };
        div()
            .id("dynamic-picker-results")
            .max_h(px(150.))
            .overflow_y_scroll()
            .child(buttons)
            .into_any_element()
    }
}

fn person_button(person: &Person, busy: bool, cx: &Context<ComposerView>) -> Button {
    let segment = Segment::Mention(person.clone());
    Button::new(("dynamic-mention", person.id.get() as usize))
        .secondary()
        .label(format!("@{}", person.name))
        .disabled(busy)
        .on_click(
            cx.listener(move |view, _, window, cx| view.insert_segment(segment.clone(), window, cx)),
        )
}
