use std::num::NonZeroU64;

use app_core::{
    RequestError,
    space::account::{OwnSpace, Profile, ProfileFields, SUBMISSION_URL, Sex},
};
use gpui_kit::{
    App, Context, Div, Entity, EventEmitter, FontWeight, ObjectFit, PathPromptOptions, Subscription,
    Task, Window,
    base::input::{InputState, TextareaState},
    component::{
        WindowExt,
        input::{Input, Textarea},
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_account::privacy::PrivacyForm;
use ui_core::snapshot::Load;
use ui_kit::ui::{self, Palette};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Profile,
    Privacy,
    Devices,
    Login,
    Coins,
    Experience,
}

impl Section {
    const ALL: [Self; 6] = [
        Self::Profile,
        Self::Privacy,
        Self::Devices,
        Self::Login,
        Self::Coins,
        Self::Experience,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Profile => "账号资料",
            Self::Privacy => "空间隐私",
            Self::Devices => "登录设备",
            Self::Login => "登录记录",
            Self::Coins => "硬币记录",
            Self::Experience => "经验记录",
        }
    }

    fn load(self, client: OwnSpace) -> Result<SectionData, RequestError> {
        let (headings, rows) = match self {
            Self::Profile => return client.profile().map(SectionData::Profile),
            Self::Privacy => {
                return client.privacy().map(PrivacyForm::new).map(SectionData::Privacy);
            }
            Self::Devices => (
                ["设备名称", "最近登录", "来源"],
                client
                    .devices()?
                    .into_iter()
                    .map(|device| {
                        let mut name = device.device_name.unwrap_or_default();
                        if device.is_current_device == Some(true) {
                            name.push_str("（本机）");
                        }
                        [
                            name,
                            device.latest_login_at.unwrap_or_default(),
                            device.source.unwrap_or_default(),
                        ]
                    })
                    .collect(),
            ),
            Self::Login => (
                ["登录时间", "IP 地址", "地理位置"],
                client
                    .login_history()?
                    .into_iter()
                    .map(|record| {
                        [
                            record.time_at.unwrap_or_default(),
                            record.ip.unwrap_or_default(),
                            record.geo.unwrap_or_default(),
                        ]
                    })
                    .collect(),
            ),
            Self::Coins | Self::Experience => {
                let records = match self {
                    Self::Coins => client.coin_history()?,
                    _ => client.experience_history()?,
                };
                (
                    ["时间", "变化", "原因"],
                    records
                        .into_iter()
                        .map(|record| [record.time, record.delta, record.reason])
                        .collect(),
                )
            }
        };
        Ok(SectionData::Records { headings, rows })
    }
}

enum SectionData {
    Profile(Profile),
    Privacy(PrivacyForm),
    Records {
        headings: [&'static str; 3],
        rows: Vec<[String; 3]>,
    },
}

pub enum SpaceAccountEvent {
    ProfileChanged,
    SelectSection(Section),
}

pub struct SpaceAccountView {
    uid: NonZeroU64,
    palette: Palette,
    section: Section,
    pending_section: Option<Section>,
    data: Load<SectionData>,
    pending: Option<Task<()>>,
    status: Option<String>,
    nickname: Entity<InputState>,
    signature: Entity<TextareaState>,
    birthday: Entity<InputState>,
    sex: Sex,
    _input_changes: [Subscription; 3],
}

impl EventEmitter<SpaceAccountEvent> for SpaceAccountView {}

impl SpaceAccountView {
    pub fn new(uid: NonZeroU64, section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let nickname = cx.new(|cx| InputState::new(window, cx).placeholder("输入昵称"));
        let signature = cx.new(|cx| TextareaState::new(window, cx).placeholder("输入个性签名"));
        let birthday = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD"));
        let input_changes = [
            cx.observe(&nickname, |_, _, cx| cx.notify()),
            cx.observe(&signature, |_, _, cx| cx.notify()),
            cx.observe(&birthday, |_, _, cx| cx.notify()),
        ];
        let mut view = Self {
            uid,
            palette: Palette::LIGHT,
            section,
            pending_section: None,
            data: Load::Loading,
            pending: None,
            status: None,
            nickname,
            signature,
            birthday,
            sex: Sex::default(),
            _input_changes: input_changes,
        };
        view.load(section, window, cx);
        view
    }

    pub fn section(&self) -> Section {
        self.section
    }

    pub fn restore_section(&mut self, section: Section, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            self.pending_section = (self.section != section).then_some(section);
        } else if self.section != section {
            self.load(section, window, cx);
        }
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    fn client(&self, cx: &App) -> Result<OwnSpace, RequestError> {
        ui_core::services::application(cx).own_space_client(self.uid)
    }

    fn busy(&self) -> bool {
        self.pending.is_some() && !matches!(self.data, Load::Loading)
    }

    fn request<T: Send + 'static>(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(OwnSpace) -> Result<T, RequestError> + Send + 'static,
        finish: impl FnOnce(&mut Self, Result<T, RequestError>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let client = self.client(cx);
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = cx.background_executor().spawn(async move { run(client?) }).await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.pending = None;
                finish(this, result, window, cx);
                this.apply_pending_section(window, cx);
                cx.notify();
            });
        });
        self.pending = Some(task);
        cx.notify();
    }

    fn apply_pending_section(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.busy()
            && let Some(section) = self.pending_section.take()
        {
            self.load(section, window, cx);
        }
    }

    fn load(&mut self, section: Section, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.section = section;
        self.data = Load::Loading;
        self.status = None;
        self.request(
            window,
            cx,
            move |client| section.load(client),
            |this, result, window, cx| {
                if let Ok(SectionData::Profile(profile)) = &result {
                    this.fill_profile(&profile.fields, window, cx);
                }
                this.data = result.into();
            },
        );
    }

    fn fill_profile(&mut self, fields: &ProfileFields, window: &mut Window, cx: &mut Context<Self>) {
        self.nickname
            .update(cx, |input, cx| input.set_value(fields.uname.clone(), window, cx));
        self.signature.update(cx, |input, cx| {
            input.set_value(fields.sign.as_deref().unwrap_or_default(), window, cx)
        });
        self.birthday.update(cx, |input, cx| {
            let birthday = fields.birthday.as_deref().filter(|date| *date != "0000-00-00");
            input.set_value(birthday.unwrap_or_default(), window, cx)
        });
        self.sex = fields.sex;
    }

    fn profile_draft(&self, cx: &App) -> ProfileFields {
        let sign = self.signature.read(cx).value().to_string();
        let birthday = self.birthday.read(cx).value().trim().to_string();
        ProfileFields {
            uname: self.nickname.read(cx).value().trim().to_string(),
            sign: (!sign.is_empty()).then_some(sign),
            birthday: (!birthday.is_empty()).then_some(birthday),
            sex: self.sex,
        }
    }

    fn save_profile(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Load::Ready(SectionData::Profile(profile)) = &self.data else {
            return;
        };
        let fields = self.profile_draft(cx);
        if fields.birthday.is_none()
            && profile
                .fields
                .birthday
                .as_deref()
                .is_some_and(|date| !date.is_empty() && date != "0000-00-00")
        {
            self.status = Some("出生日期须采用 YYYY-MM-DD 格式。".into());
            cx.notify();
            return;
        }
        self.status = None;
        self.request(
            window,
            cx,
            move |client| {
                client.save_profile(&fields)?;
                Ok(fields)
            },
            |this, result, window, cx| match result {
                Ok(fields) => {
                    this.fill_profile(&fields, window, cx);
                    if let Load::Ready(SectionData::Profile(profile)) = &mut this.data {
                        profile.fields = fields;
                    }
                    cx.emit(SpaceAccountEvent::ProfileChanged);
                }
                Err(error) => this.status = Some(error.to_string()),
            },
        );
    }

    fn choose_avatar(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.status = None;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择头像图片".into()),
        });
        self.pending = Some(cx.spawn_in(window, async move |view, cx| {
            let result = prompt.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.pending = None;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.request(
                                window,
                                cx,
                                move |client| {
                                    client.upload_avatar(&path)?;
                                    Ok(client.profile().ok().and_then(|profile| profile.face))
                                },
                                |this, result, window, cx| match result {
                                    Ok(face) => {
                                        if let (Some(face), Load::Ready(SectionData::Profile(profile))) =
                                            (face, &mut this.data)
                                        {
                                            profile.face = Some(face);
                                        } else {
                                            window.push_notification("已更换头像。", cx);
                                        }
                                        cx.emit(SpaceAccountEvent::ProfileChanged);
                                    }
                                    Err(error) => this.status = Some(error.to_string()),
                                },
                            );
                        }
                    }
                    Ok(Err(_)) => this.status = Some("无法打开头像文件选择器。".into()),
                    _ => {}
                }
                this.apply_pending_section(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save_privacy(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Load::Ready(SectionData::Privacy(form)) = &self.data else {
            return;
        };
        let changes = form.changes();
        if changes.is_empty() {
            return;
        }
        self.status = None;
        self.request(
            window,
            cx,
            move |client| client.save_privacy(&changes),
            |this, result, _, cx| match result {
                Ok(()) => {
                    if let Load::Ready(SectionData::Privacy(form)) = &mut this.data {
                        form.commit();
                    }
                    cx.emit(SpaceAccountEvent::ProfileChanged);
                }
                Err(error) => this.status = Some(error.to_string()),
            },
        );
    }

    fn render_profile(&self, profile: &Profile, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let locked = self.busy();
        let draft = self.profile_draft(cx);
        let changed = draft.uname != profile.fields.uname
            || draft.sign.as_deref().unwrap_or_default()
                != profile.fields.sign.as_deref().unwrap_or_default()
            || draft.birthday.as_deref().unwrap_or_default()
                != profile
                    .fields
                    .birthday
                    .as_deref()
                    .filter(|date| *date != "0000-00-00")
                    .unwrap_or_default()
            || draft.sex != profile.fields.sex;
        let can_save = changed && !locked;
        panel(palette)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .size(px(64.))
                            .flex_none()
                            .rounded_full()
                            .overflow_hidden()
                            .child(ui::cover(profile.face.as_ref(), ObjectFit::Cover)),
                    )
                    .child(
                        ui::button("space-edit-avatar", "更换头像", false)
                            .when(locked, |button| button.opacity(0.55))
                            .when(!locked, |button| {
                                button.on_click(
                                    cx.listener(|this, _, window, cx| this.choose_avatar(window, cx)),
                                )
                            }),
                    ),
            )
            .child(field("昵称").child(Input::new(&self.nickname).disabled(locked)))
            .children((draft.uname != profile.fields.uname).then(|| {
                div()
                    .text_sm()
                    .text_color(rgb(palette.muted))
                    .child("修改昵称可能消耗 6 个硬币。")
            }))
            .child(field("个性签名").child(Textarea::new(&self.signature).h(px(80.)).disabled(locked)))
            .child(field("性别").child(div().flex().gap_2().children(
                Sex::ALL.into_iter().enumerate().map(|(index, sex)| {
                    ui::button(("space-profile-sex", index), sex.label(), self.sex == sex)
                        .when(locked, |button| button.opacity(0.55))
                        .when(!locked, |button| {
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.sex = sex;
                                cx.notify();
                            }))
                        })
                }),
            )))
            .child(field("出生日期").child(Input::new(&self.birthday).w(px(200.)).disabled(locked)))
            .child(
                div().flex().child(
                    ui::button("space-save-profile", if locked { "处理中…" } else { "保存资料" }, true)
                        .when(!can_save, |button| button.opacity(0.55))
                        .when(can_save, |button| {
                            button.on_click(
                                cx.listener(|this, _, window, cx| this.save_profile(window, cx)),
                            )
                        }),
                ),
            )
    }

    fn render_records(&self, headings: &[&'static str; 3], rows: &[[String; 3]]) -> Div {
        let palette = self.palette;
        if rows.is_empty() {
            return ui::notice(palette, "暂无记录", None);
        }
        panel(palette)
            .child(
                record_row(palette, headings.iter().map(|heading| heading.to_string()))
                    .text_color(rgb(palette.muted))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .children(rows.iter().map(|row| record_row(palette, row.iter().cloned())))
    }
}

impl Render for SpaceAccountView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let locked = self.busy();
        let section = self.section;
        let content = match &self.data {
            Load::Loading => ui::notice(palette, "正在读取账号信息…", None),
            Load::Failed(error) => ui::notice(palette, "无法读取账号信息", Some(&error.to_string()))
                .child(
                    ui::button("space-account-retry", "重试", false).on_click(
                        cx.listener(move |this, _, window, cx| this.load(section, window, cx)),
                    ),
                ),
            Load::Ready(SectionData::Profile(profile)) => self.render_profile(profile, cx),
            Load::Ready(SectionData::Privacy(form)) => form.render(
                locked,
                |view, key, value| {
                    if let Load::Ready(SectionData::Privacy(form)) = &mut view.data {
                        form.set(key, value);
                    }
                },
                Self::save_privacy,
                cx,
            ),
            Load::Ready(SectionData::Records { headings, rows }) => self.render_records(headings, rows),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .text_color(rgb(palette.ink))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .pr_1()
                            .text_sm()
                            .text_color(rgb(palette.muted))
                            .child(format!("UID {}", self.uid)),
                    )
                    .child(ui::feedback::copy_button(
                        "space-copy-uid",
                        "复制 UID",
                        self.uid.to_string(),
                        |button| {
                            button
                                .min_h(px(32.))
                                .max_w_full()
                                .flex_none()
                                .text_size(px(13.))
                                .line_height(px(18.))
                        },
                    ))
                    .child(
                        ui::button("space-open-submission", "网页投稿", false)
                            .on_click(|_, _, cx| cx.open_url(SUBMISSION_URL)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(Section::ALL.into_iter().enumerate().map(|(index, candidate)| {
                        ui::button(
                            ("space-account-section", index),
                            candidate.label(),
                            section == candidate,
                        )
                        .when(locked && section != candidate, |button| button.opacity(0.55))
                        .when(!locked && section != candidate, |button| {
                            button.on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SpaceAccountEvent::SelectSection(candidate));
                            }))
                        })
                    })),
            )
            .children(
                self.status
                    .as_ref()
                    .map(|status| div().text_sm().text_color(rgb(palette.muted)).child(status.clone())),
            )
            .child(content)
    }
}

fn panel(palette: Palette) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(palette.panel_border())
        .bg(palette.surface_fill())
}

fn field(label: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(label))
}

fn record_row(palette: Palette, values: impl IntoIterator<Item = String>) -> Div {
    div()
        .flex()
        .gap_3()
        .items_start()
        .border_b_1()
        .border_color(palette.panel_border())
        .pb_2()
        .text_sm()
        .children(values.into_iter().map(|value| {
            div().flex_1().min_w_0().child(if value.is_empty() {
                "—".to_string()
            } else {
                value
            })
        }))
}
