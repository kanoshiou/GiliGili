use std::path::PathBuf;

use app_core::{
    Application, RequestError,
    accounts::Session,
    comments::Picture,
    dynamics::{
        ATTACHMENT_DELAY, Attachment, PICTURE_LIMIT, Post, RESERVATION_TITLE_LIMIT, ReservationDraft,
        VOTE_DESCRIPTION_LIMIT, VOTE_OPTION_LIMIT, VOTE_OPTIONS, VOTE_TITLE_LIMIT, VoteDraft,
        VoteOptionDraft,
    },
};
use chrono::{Local, TimeDelta};
use gpui_kit::{
    AppContext, Context, Div, Entity, ExternalPaths, FontWeight, ObjectFit, PathPromptOptions, Window,
    assets::IconName,
    base::input::InputState,
    component::{
        Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
        input::Input,
    },
    div, img,
    prelude::*,
    px, rgb,
};
use http::HeaderValue;

use super::{ComposerView, caption, date_input, date_value, field, flow, icon_button, new_date};
use ui_kit::ui::{
    self, Palette,
    picture_input::{PictureInput, PictureSource, supported_picture},
};

#[derive(Clone)]
pub(super) enum PictureDraft {
    Local(PictureSource),
    Uploaded { picture: Picture, source: Option<PictureSource> },
}

impl PictureDraft {
    pub(super) fn remote(picture: Picture) -> Self {
        Self::Uploaded { picture, source: None }
    }

    fn source(&self) -> Option<&PictureSource> {
        match self {
            Self::Local(source) => Some(source),
            Self::Uploaded { source, .. } => source.as_ref(),
        }
    }

    fn element(&self, fit: ObjectFit) -> Div {
        match self {
            Self::Local(source) => div()
                .size_full()
                .child(img(source.path().to_owned()).size_full().object_fit(fit)),
            Self::Uploaded { picture, .. } => ui::cover(Some(&picture.url), fit),
        }
    }

    pub(super) fn upload(
        &mut self,
        api: &Application,
        session: &Session,
        cookie: &HeaderValue,
        vote: bool,
    ) -> Result<Picture, RequestError> {
        match self {
            Self::Uploaded { picture, .. } => Ok(picture.clone()),
            Self::Local(source) => {
                let picture = if vote {
                    api.dynamic_attachments().upload_dynamic_vote_picture(
                        session,
                        cookie,
                        source.path(),
                    )?
                } else {
                    api.dynamic_write()
                        .upload_dynamic_picture(session, cookie, source.path())?
                };
                *self = Self::Uploaded {
                    picture: picture.clone(),
                    source: Some(source.clone()),
                };
                Ok(picture)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Target {
    Post,
    VoteOption(usize),
}

pub(super) enum Card {
    Vote(VoteForm),
    Reservation(ReservationForm),
    Attached(Attachment),
}

pub(super) struct VoteForm {
    title: Entity<InputState>,
    description: Entity<InputState>,
    pictures: bool,
    options: Vec<VoteOption>,
    choices: usize,
    ends_at: Entity<InputState>,
}

struct VoteOption {
    text: Entity<InputState>,
    picture: Option<PictureDraft>,
}

pub(super) struct ReservationForm {
    title: Entity<InputState>,
    starts_at: Entity<InputState>,
    members_only: bool,
}

#[derive(Clone)]
pub(super) enum CardSubmission {
    Vote {
        draft: VoteDraft,
        pictures: Vec<Option<PictureDraft>>,
    },
    Reservation(ReservationDraft),
    Attached(Attachment),
}

impl Card {
    pub(super) fn from_post(post: &Post) -> Vec<Self> {
        [
            post.vote.map(|id| Attachment::Vote {
                id,
                title: post.vote_title.clone().unwrap_or_else(|| "投票".into()),
            }),
            post.reservation
                .as_ref()
                .map(|reservation| Attachment::Reservation(reservation.id)),
        ]
        .into_iter()
        .flatten()
        .map(Self::Attached)
        .collect()
    }

    pub(super) fn is_vote(&self) -> bool {
        matches!(self, Self::Vote(_) | Self::Attached(Attachment::Vote { .. }))
    }

    pub(super) fn prepare(
        &self,
        scheduled_at: Option<i64>,
        cx: &Context<ComposerView>,
    ) -> Result<CardSubmission, String> {
        match self {
            Self::Vote(form) => form.prepare(scheduled_at, cx),
            Self::Reservation(form) => form.prepare(scheduled_at, cx),
            Self::Attached(attachment) => Ok(CardSubmission::Attached(attachment.clone())),
        }
    }

    pub(super) fn retain(&mut self, submitted: CardSubmission) {
        match submitted {
            CardSubmission::Attached(attachment) => *self = Self::Attached(attachment),
            CardSubmission::Vote { pictures, .. } => {
                if let Self::Vote(form) = self
                    && form.pictures
                {
                    for (option, picture) in form.options.iter_mut().zip(pictures) {
                        option.picture = picture;
                    }
                }
            }
            CardSubmission::Reservation(_) => {}
        }
    }
}

impl CardSubmission {
    pub(super) fn attach(
        &mut self,
        api: &Application,
        session: &Session,
        cookie: &HeaderValue,
    ) -> Result<Attachment, RequestError> {
        let attachment = match self {
            Self::Vote { draft, pictures } => {
                for (option, picture) in draft.options.iter_mut().zip(pictures.iter_mut()) {
                    if let Some(picture) = picture {
                        option.picture = Some(picture.upload(api, session, cookie, true)?);
                    }
                }
                let title = draft.title.clone();
                let id =
                    api.dynamic_attachments()
                        .create_dynamic_vote(session, cookie, draft.clone())?;
                Attachment::Vote { id, title }
            }
            Self::Reservation(draft) => Attachment::Reservation(
                api.dynamic_attachments()
                    .create_dynamic_reservation(session, cookie, draft.clone())?,
            ),
            Self::Attached(attachment) => return Ok(attachment.clone()),
        };
        *self = Self::Attached(attachment.clone());
        Ok(attachment)
    }
}

impl ComposerView {
    pub(super) fn add_vote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.push(Card::Vote(VoteForm {
            title: cx.new(|cx| {
                InputState::new(window, cx).placeholder(format!("最多 {VOTE_TITLE_LIMIT} 字"))
            }),
            description: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(format!("选填，最多 {VOTE_DESCRIPTION_LIMIT} 字"))
            }),
            pictures: false,
            options: (0..*VOTE_OPTIONS.start())
                .map(|_| VoteOption::new(window, cx))
                .collect(),
            choices: 1,
            ends_at: new_date(Local::now() + TimeDelta::days(1), window, cx),
        }));
        self.picker = None;
        cx.notify();
    }

    pub(super) fn add_reservation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.push(Card::Reservation(ReservationForm {
            title: cx.new(|cx| {
                InputState::new(window, cx).placeholder(format!("最多 {RESERVATION_TITLE_LIMIT} 字"))
            }),
            starts_at: new_date(Local::now() + TimeDelta::days(1), window, cx),
            members_only: false,
        }));
        self.picker = None;
        cx.notify();
    }

    fn vote_mut(&mut self) -> Option<&mut VoteForm> {
        self.cards.iter_mut().find_map(|card| match card {
            Card::Vote(form) => Some(form),
            _ => None,
        })
    }

    pub(super) fn add_pictures_button(&self, cx: &Context<Self>) -> Button {
        icon_button("dynamic-add-pictures", IconName::Image, "添加图片")
            .disabled(self.picture_input_busy() || self.pictures.len() >= PICTURE_LIMIT)
            .on_click(cx.listener(|view, _, _, cx| view.choose_pictures(Target::Post, cx)))
    }

    fn choose_pictures(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.is_submitting() || self.files.is_some() {
            return;
        }
        let multiple = matches!(target, Target::Post);
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: Some(
                if multiple {
                    "添加动态图片"
                } else {
                    "选择投票图片"
                }
                .into(),
            ),
        });
        self.files = Some(cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.files.take();
                match result {
                    Ok(Ok(Some(paths))) => view.apply_pictures(target, paths),
                    Ok(Err(error)) => view.message = Some(format!("无法选择图片。{error}")),
                    _ => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply_pictures(&mut self, target: Target, paths: Vec<PathBuf>) {
        self.message = None;
        match target {
            Target::Post => {
                for path in paths {
                    self.add_picture(PictureInput::File(path));
                }
            }
            Target::VoteOption(index) => {
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                if !supported_picture(&path) {
                    self.message = Some("请选择 PNG、JPEG 或 WebP 图片。".into());
                } else if let Some(option) = self.vote_mut().and_then(|vote| vote.options.get_mut(index))
                {
                    option.picture = Some(PictureDraft::Local(PictureSource::File(path)));
                }
            }
        }
    }

    fn add_picture(&mut self, input: PictureInput) {
        if self.pictures.len() >= PICTURE_LIMIT {
            self.message = Some(format!("最多添加 {PICTURE_LIMIT} 张图片。"));
            return;
        }
        match input.prepare() {
            Ok(source) => {
                if !self.pictures.iter().any(|draft| draft.source() == Some(&source)) {
                    self.pictures.push(PictureDraft::Local(source));
                }
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn picture_input_busy(&self) -> bool {
        self.is_submitting() || self.files.is_some()
    }

    pub(super) fn drop_pictures(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.picture_input_busy() {
            self.apply_pictures(Target::Post, paths.paths().to_vec());
            cx.notify();
        }
    }

    pub(super) fn paste_pictures(&mut self, cx: &mut Context<Self>) -> bool {
        if self.picture_input_busy() {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let Some(pictures) = PictureInput::from_clipboard(&item) else {
            return false;
        };
        self.message = None;
        for picture in pictures {
            self.add_picture(picture);
        }
        cx.notify();
        true
    }

    pub(super) fn paste_picture_button(&self, cx: &Context<Self>) -> Button {
        Button::new("dynamic-paste-picture")
            .ghost()
            .small()
            .text_color(rgb(self.palette.muted))
            .label("粘贴图片")
            .tooltip("粘贴 PNG、JPEG 或 WebP 图片")
            .disabled(self.picture_input_busy() || self.pictures.len() >= PICTURE_LIMIT)
            .on_click(cx.listener(|view, _, _, cx| {
                if !view.paste_pictures(cx) {
                    view.set_message("剪贴板中没有图片。", cx);
                }
            }))
    }

    pub(super) fn picture_list(&self, cx: &Context<Self>) -> Div {
        let disabled = self.picture_input_busy();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption(
                &format!("图片 {} / {PICTURE_LIMIT}", self.pictures.len()),
                self.palette,
            ))
            .child(flow().children(self.pictures.iter().enumerate().map(|(index, picture)| {
                let preview = picture.clone();
                let path = match picture.source() {
                    Some(PictureSource::File(path)) => path.file_name(),
                    _ => None,
                };
                let label = path.map_or_else(
                    || format!("预览图片 {}", index + 1),
                    |name| name.to_string_lossy().into_owned(),
                );
                let palette = self.palette;
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(("dynamic-preview-picture", index))
                            .ghost()
                            .accessibility_label(label.clone())
                            .tooltip(label)
                            .disabled(disabled)
                            .child(thumbnail(picture, palette))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.preview = Some(preview.clone());
                                cx.notify();
                            })),
                    )
                    .child(
                        flow()
                            .child(self.move_picture_button(index, false, cx))
                            .child(self.move_picture_button(index, true, cx))
                            .gap_0()
                            .child(
                                Button::new(("dynamic-remove-picture", index))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .accessibility_label(format!("移除图片 {}", index + 1))
                                    .tooltip("移除图片")
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.pictures.remove(index);
                                        view.preview = None;
                                        cx.notify();
                                    })),
                            ),
                    )
            })))
    }

    fn move_picture_button(&self, index: usize, forward: bool, cx: &Context<Self>) -> Button {
        let (target, id, label, icon) = if forward {
            (
                (index + 1 < self.pictures.len()).then_some(index + 1),
                "dynamic-move-picture-later",
                "后移图片",
                IconName::ArrowRight,
            )
        } else {
            (
                index.checked_sub(1),
                "dynamic-move-picture-earlier",
                "前移图片",
                IconName::ArrowLeft,
            )
        };
        let label = format!("{label} {}", index + 1);
        Button::new((id, index))
            .ghost()
            .xsmall()
            .icon(icon)
            .accessibility_label(label.clone())
            .tooltip(label)
            .disabled(self.picture_input_busy() || target.is_none())
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(target) = target {
                    view.pictures.swap(index, target);
                    cx.notify();
                }
            }))
    }

    pub(super) fn image_preview(&self, picture: &PictureDraft, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_1()
            .border_color(self.palette.panel_border())
            .rounded_md()
            .p_2()
            .child(
                flow().justify_between().child(caption("图片预览", self.palette)).child(
                    Button::new("dynamic-close-preview").ghost().label("关闭预览").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.preview = None;
                            cx.notify();
                        }),
                    ),
                ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(320.))
                    .bg(rgb(self.palette.background))
                    .child(picture.element(ObjectFit::Contain)),
            )
    }

    pub(super) fn card_form(&self, index: usize, card: &Card, cx: &Context<Self>) -> Div {
        let busy = self.is_submitting() || self.files.is_some();
        let label = match card {
            Card::Vote(_) => "发起投票".to_owned(),
            Card::Reservation(_) => "添加直播预约".to_owned(),
            Card::Attached(Attachment::Vote { title, .. }) => format!("已添加投票 · {title}"),
            Card::Attached(Attachment::Reservation(_)) => "已添加直播预约".to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_md()
            .border_1()
            .border_color(self.palette.panel_border())
            .p_3()
            .child(
                flow()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                    .when(matches!(self.mode, super::ComposeMode::New(_)), |row| {
                        row.child(
                            Button::new(("dynamic-remove-attachment", index))
                                .ghost()
                                .label("移除附件")
                                .disabled(busy)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.cards.remove(index);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(match card {
                Card::Vote(form) => Some(form.render(busy, self.palette, cx)),
                Card::Reservation(form) => Some(form.render(busy, self.palette, cx)),
                Card::Attached(_) => None,
            })
    }
}

impl VoteForm {
    fn prepare(
        &self,
        scheduled_at: Option<i64>,
        cx: &Context<ComposerView>,
    ) -> Result<CardSubmission, String> {
        let title = required_text(&self.title, "投票标题", VOTE_TITLE_LIMIT, cx)?;
        let description = self.description.read(cx).value().trim().to_owned();
        if description.chars().count() > VOTE_DESCRIPTION_LIMIT {
            return Err(format!("投票说明最多 {VOTE_DESCRIPTION_LIMIT} 字。"));
        }
        let ends_at = attachment_time(&self.ends_at, "投票截止时间", scheduled_at, cx)?;
        let options = self
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let label = format!("投票选项 {}", index + 1);
                let text = required_text(&option.text, &label, VOTE_OPTION_LIMIT, cx)?;
                if self.pictures && option.picture.is_none() {
                    return Err(format!("请为{label}添加图片。"));
                }
                Ok(VoteOptionDraft { text, picture: None })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let pictures = self
            .options
            .iter()
            .map(|option| {
                if self.pictures {
                    option.picture.clone()
                } else {
                    None
                }
            })
            .collect();
        Ok(CardSubmission::Vote {
            draft: VoteDraft {
                title,
                description,
                options,
                max_choices: self.choices,
                ends_at,
            },
            pictures,
        })
    }

    fn render(&self, busy: bool, palette: Palette, cx: &Context<ComposerView>) -> Div {
        let option_count = self.options.len();
        let choice_label = if self.choices == 1 {
            "单选".to_owned()
        } else {
            format!("多选（最多 {} 项）", self.choices)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(flow().children(
                [(false, "文字投票"), (true, "图片投票")].into_iter().enumerate().map(
                    |(index, (pictures, label))| {
                        Button::new(("dynamic-vote-style", index))
                            .secondary()
                            .label(label)
                            .selected(self.pictures == pictures)
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(vote) = view.vote_mut() {
                                    vote.pictures = pictures;
                                    cx.notify();
                                }
                            }))
                    },
                ),
            ))
            .child(field("投票标题", Input::new(&self.title).disabled(busy), palette))
            .child(field("投票说明", Input::new(&self.description).disabled(busy), palette))
            .children(self.options.iter().enumerate().map(|(index, option)| {
                let can_remove = option_count > *VOTE_OPTIONS.start();
                let picture_label = if option.picture.is_some() {
                    "更换图片"
                } else {
                    "选择图片"
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(caption(&format!("选项 {}", index + 1), palette))
                    .child(
                        flow()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(145.))
                                    .child(Input::new(&option.text).disabled(busy)),
                            )
                            .when(self.pictures, |row| {
                                row.when_some(option.picture.as_ref(), |row, picture| {
                                    row.child(
                                        div()
                                            .size(px(42.))
                                            .rounded_md()
                                            .overflow_hidden()
                                            .child(picture.element(ObjectFit::Cover)),
                                    )
                                })
                                .child(
                                    Button::new(("dynamic-vote-picture", index))
                                        .secondary()
                                        .label(picture_label)
                                        .disabled(busy)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.choose_pictures(Target::VoteOption(index), cx)
                                        })),
                                )
                            })
                            .when(can_remove, |row| {
                                row.child(
                                    Button::new(("dynamic-vote-remove-option", index))
                                        .ghost()
                                        .label("移除选项")
                                        .disabled(busy)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if let Some(vote) = view.vote_mut() {
                                                vote.options.remove(index);
                                                vote.choices = vote.choices.min(vote.options.len());
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    )
            }))
            .child(
                flow().child(
                    Button::new("dynamic-vote-add-option")
                        .secondary()
                        .label("添加选项")
                        .disabled(busy || option_count >= *VOTE_OPTIONS.end())
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(vote) = view.vote_mut() {
                                vote.options.push(VoteOption::new(window, cx));
                                cx.notify();
                            }
                        })),
                ),
            )
            .child(
                flow().child(caption(&choice_label, palette)).children(
                    [(-1isize, "减少可选项"), (1, "增加可选项")]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (delta, label))| {
                            let choices = self.choices.saturating_add_signed(delta);
                            Button::new(("dynamic-vote-choice", index))
                                .secondary()
                                .label(label)
                                .disabled(busy || !(1..=option_count).contains(&choices))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(vote) = view.vote_mut() {
                                        vote.choices = choices;
                                        cx.notify();
                                    }
                                }))
                        }),
                ),
            )
            .child(flow().child(caption("截止时间（本地）", palette)).child(date_input(
                &self.ends_at,
                "投票截止时间",
                busy,
            )))
    }
}

impl VoteOption {
    fn new(window: &mut Window, cx: &mut Context<ComposerView>) -> Self {
        Self {
            text: cx.new(|cx| {
                InputState::new(window, cx).placeholder(format!("最多 {VOTE_OPTION_LIMIT} 字"))
            }),
            picture: None,
        }
    }
}

impl ReservationForm {
    fn prepare(
        &self,
        scheduled_at: Option<i64>,
        cx: &Context<ComposerView>,
    ) -> Result<CardSubmission, String> {
        let title = required_text(&self.title, "直播预约标题", RESERVATION_TITLE_LIMIT, cx)?;
        let starts_at = attachment_time(&self.starts_at, "直播预约时间", scheduled_at, cx)?;
        Ok(CardSubmission::Reservation(ReservationDraft {
            title,
            starts_at,
            members_only: self.members_only,
        }))
    }

    fn render(&self, busy: bool, palette: Palette, cx: &Context<ComposerView>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(flow().children(
                [(false, "公开直播"), (true, "大航海直播")].into_iter().enumerate().map(
                    |(index, (members_only, label))| {
                        Button::new(("dynamic-reservation-access", index))
                            .secondary()
                            .label(label)
                            .selected(self.members_only == members_only)
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(Card::Reservation(reservation)) = view
                                    .cards
                                    .iter_mut()
                                    .find(|card| matches!(card, Card::Reservation(_)))
                                {
                                    reservation.members_only = members_only;
                                    cx.notify();
                                }
                            }))
                    },
                ),
            ))
            .child(field("直播预约标题", Input::new(&self.title).disabled(busy), palette))
            .child(flow().child(caption("预约时间（本地）", palette)).child(date_input(
                &self.starts_at,
                "直播预约时间",
                busy,
            )))
    }
}

fn required_text(
    input: &Entity<InputState>,
    label: &str,
    limit: usize,
    cx: &Context<ComposerView>,
) -> Result<String, String> {
    let text = input.read(cx).value().trim().to_owned();
    if text.is_empty() {
        Err(format!("请填写{label}。"))
    } else if text.chars().count() > limit {
        Err(format!("{label}最多 {limit} 字。"))
    } else {
        Ok(text)
    }
}

fn attachment_time(
    input: &Entity<InputState>,
    label: &str,
    scheduled_at: Option<i64>,
    cx: &Context<ComposerView>,
) -> Result<i64, String> {
    let time = date_value(input, label, cx)?;
    if !ATTACHMENT_DELAY.contains(&time.saturating_sub(Local::now().timestamp())) {
        return Err(format!(
            "{label}需比当前时间至少晚 {} 分钟且在 {} 天内。",
            ATTACHMENT_DELAY.start() / 60,
            ATTACHMENT_DELAY.end() / 86_400
        ));
    }
    if scheduled_at.is_some_and(|scheduled| scheduled >= time) {
        return Err(format!("{label}需晚于定时发布时间。"));
    }
    Ok(time)
}

fn thumbnail(picture: &PictureDraft, palette: Palette) -> Div {
    div()
        .size(px(72.))
        .bg(rgb(palette.background))
        .rounded_md()
        .overflow_hidden()
        .child(picture.element(ObjectFit::Cover))
}
