use std::num::NonZeroU64;

use app_core::{
    RequestError,
    space::account::{OwnSpace, Profile, ProfileFields, Sex, BalanceRecord, LoginDevice, LoginRecord},
};
use gpui_kit::{
    App, Context, Div, Entity, EventEmitter, PathPromptOptions, Subscription, Task, Window,
    base::input::{InputState, TextareaState},
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::Textarea,
    },
    div,
    prelude::*,
    rems, rgb,
};

use ui_account::privacy::PrivacyForm;
use ui_core::snapshot::{Load, Read};
use ui_kit::ui::{
    self, Palette,
    settings::{self, SettingRow, hint, row_inset, segmented_control},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Profile,
    Privacy,
    Security,
    Balance(BalanceKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BalanceKind {
    Coins,
    Experience,
}

impl Section {
    pub(super) fn menu_sections(self) -> [Self; 3] {
        let balance = match self {
            Self::Balance(kind) => kind,
            _ => BalanceKind::Coins,
        };
        [Self::Privacy, Self::Security, Self::Balance(balance)]
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Profile => "账号资料",
            Self::Privacy => "空间隐私",
            Self::Security => "登录与安全",
            Self::Balance(_) => "硬币与经验",
        }
    }
}

enum SectionData {
    Profile(Profile),
    Privacy(PrivacyForm),
    Security {
        devices: Read<Vec<LoginDevice>>,
        logins: Read<Vec<LoginRecord>>,
    },
    Balance(Vec<BalanceRecord>),
}

pub enum SpaceAccountEvent {
    ProfileChanged,
    SelectSection(Section),
}

pub struct SpaceAccountView {
    uid: NonZeroU64,
    avatar: Option<String>,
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
            avatar: None,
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

    pub fn set_avatar(&mut self, avatar: Option<String>, cx: &mut Context<Self>) {
        self.avatar = avatar;
        cx.notify();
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
        self.status = None;
        if section == Section::Security {
            self.pending = None;
            self.data = Load::Ready(SectionData::Security { devices: Read::Idle, logins: Read::Idle });
            self.load_devices(cx);
            self.load_logins(cx);
            return;
        }
        self.data = Load::Loading;
        self.request(
            window,
            cx,
            move |client| match section {
                Section::Profile => client.profile().map(SectionData::Profile),
                Section::Privacy => client.privacy().map(PrivacyForm::new).map(SectionData::Privacy),
                Section::Balance(BalanceKind::Coins) => client.coin_history().map(SectionData::Balance),
                Section::Balance(BalanceKind::Experience) => {
                    client.experience_history().map(SectionData::Balance)
                }
                Section::Security => unreachable!(),
            },
            |this, result, window, cx| {
                if let Ok(SectionData::Profile(profile)) = &result {
                    this.fill_profile(&profile.fields, window, cx);
                }
                this.data = result.into();
            },
        );
    }

    fn load_devices(&mut self, cx: &mut Context<Self>) {
        self.load_security(
            |client| client.devices(),
            |data| match data {
                SectionData::Security { devices, .. } => Some(devices),
                _ => None,
            },
            cx,
        );
    }

    fn load_logins(&mut self, cx: &mut Context<Self>) {
        self.load_security(
            |client| client.login_history(),
            |data| match data {
                SectionData::Security { logins, .. } => Some(logins),
                _ => None,
            },
            cx,
        );
    }

    fn load_security<T: Send + 'static>(
        &mut self,
        fetch: fn(OwnSpace) -> Result<Vec<T>, RequestError>,
        field: fn(&mut SectionData) -> Option<&mut Read<Vec<T>>>,
        cx: &mut Context<Self>,
    ) {
        let client = self.client(cx);
        if let Load::Ready(data) = &mut self.data
            && let Some(state) = field(data)
        {
            let task = cx.spawn(async move |view, cx| {
                let result = cx.background_executor().spawn(async move { fetch(client?) }).await;
                let _ = view.update(cx, |this, cx| {
                    if let Load::Ready(data) = &mut this.data
                        && let Some(state) = field(data)
                    {
                        *state = result.into();
                        cx.notify();
                    }
                });
            });
            *state = Read::Loading { _task: task };
            cx.notify();
        }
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
                                move |client| client.upload_avatar(&path),
                                |this, result, _, cx| match result {
                                    Ok(()) => {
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
        let avatar = settings::action_flow()
            .child(ui_account::avatar(
                self.avatar
                    .as_ref()
                    .or(profile.face.as_ref())
                    .filter(|url| !url.is_empty()),
                gpui_kit::px(44.),
                palette,
            ))
            .child(
                Button::new("space-edit-avatar")
                    .ghost()
                    .small()
                    .label("更换头像")
                    .disabled(locked)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_avatar(window, cx))),
            );
        let sex = segmented_control(
            "space-profile-sex",
            Sex::ALL.map(Sex::label),
            Sex::ALL.iter().position(|value| *value == self.sex),
            locked,
            cx.listener(|this, &index: &usize, _, cx| {
                this.sex = Sex::ALL[index];
                cx.notify();
            }),
            cx,
        );
        let state = if locked {
            "处理中…"
        } else if changed {
            "有未保存的修改"
        } else {
            "未修改"
        };
        let actions = row_inset()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(hint(self.status.as_deref().unwrap_or(state).to_owned(), cx).min_w_0())
            .child(
                Button::new("space-save-profile")
                    .primary()
                    .small()
                    .label("保存资料")
                    .disabled(locked || !changed)
                    .on_click(cx.listener(|this, _, window, cx| this.save_profile(window, cx))),
            );
        let width = rems(21.);
        let nickname = settings::inset_input(&self.nickname, cx)
            .w(width)
            .max_w_full()
            .disabled(locked);
        let signature = Textarea::new(&self.signature)
            .w(width)
            .max_w_full()
            .h(rems(5.))
            .bg(settings::input_surface(cx))
            .border_color(settings::control_border(cx))
            .rounded(settings::CONTROL_RADIUS)
            .disabled(locked);
        let birthday = settings::inset_input(&self.birthday, cx)
            .w(settings::SELECT_WIDTH)
            .max_w_full()
            .disabled(locked);
        settings::section_card(
            [
                SettingRow::new("头像", avatar).render(cx),
                SettingRow::new("昵称", nickname)
                    .render(cx)
                    .when(draft.uname != profile.fields.uname, |row| {
                        row.child(hint("修改昵称可能消耗 6 个硬币。", cx).w_full().text_right())
                    }),
                SettingRow::new("个性签名", signature).render(cx),
                SettingRow::new("性别", sex).render(cx),
                SettingRow::new("出生日期", birthday).render(cx),
                actions,
            ],
            cx,
        )
    }

    fn security_card<T>(
        &self,
        title: &'static str,
        data: &Read<Vec<T>>,
        retry: fn(&mut Self, &mut Context<Self>),
        render: impl Fn(&T) -> Div,
        cx: &Context<Self>,
    ) -> Div {
        let message = match data {
            Read::Ready(rows) if !rows.is_empty() => {
                return settings::section(title, None, rows.iter().map(render), cx);
            }
            Read::Ready(_) => hint("暂无记录", cx),
            Read::Idle | Read::Loading { .. } => hint("正在加载…", cx),
            Read::Failed(error) => settings::action_flow()
                .justify_between()
                .child(hint(error.to_string(), cx))
                .child(
                    Button::new(title)
                        .small()
                        .label("重试")
                        .on_click(cx.listener(move |this, _, _, cx| retry(this, cx))),
                ),
        };
        settings::section(title, None, [row_inset().content_center().child(message)], cx)
    }

    fn security(
        &self,
        devices: &Read<Vec<LoginDevice>>,
        logins: &Read<Vec<LoginRecord>>,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(settings::SECTION_GAP)
            .child(self.security_card(
                "已登录设备",
                devices,
                Self::load_devices,
                |device| {
                    let name = device
                        .device_name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("未知设备");
                    let details = [device.source.as_deref(), device.latest_login_at.as_deref()]
                        .into_iter()
                        .flatten()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    record(name.to_owned(), &details, cx)
                        .when(device.is_current_device == Some(true), |row| {
                            row.child(hint("当前设备", cx).text_color(rgb(self.palette.success.ink)))
                        })
                },
                cx,
            ))
            .child(self.security_card(
                "近期登录记录",
                logins,
                Self::load_logins,
                |login| {
                    record(
                        login.time_at.clone().unwrap_or_else(|| "—".into()),
                        login.geo.as_deref().unwrap_or_default(),
                        cx,
                    )
                    .children(login.ip.as_ref().map(|ip| hint(ip.clone(), cx)))
                },
                cx,
            ))
    }

    fn balance(&self, records: &[BalanceRecord], cx: &Context<Self>) -> Div {
        if records.is_empty() {
            return settings::section_card([row_inset().child(hint("暂无记录", cx))], cx);
        }
        settings::section_card(
            records.iter().map(|entry| {
                let (delta, color) = match entry.delta.parse::<f64>() {
                    Ok(value) if value > 0. => (format!("+{}", entry.delta), self.palette.success.ink),
                    Ok(value) if value < 0. => (entry.delta.clone(), self.palette.danger.ink),
                    _ => (entry.delta.clone(), self.palette.muted),
                };
                record(entry.reason.clone(), &entry.time, cx)
                    .child(div().flex_none().text_color(rgb(color)).child(delta))
            }),
            cx,
        )
    }
}

fn record(title: String, details: &str, cx: &App) -> Div {
    row_inset()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(settings::LABEL_SIZE)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().child(title))
                .when(!details.is_empty(), |col| col.child(hint(details.to_owned(), cx))),
        )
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
            Load::Ready(SectionData::Privacy(form)) => form
                .render(
                    locked,
                    |view, key, value| {
                        if let Load::Ready(SectionData::Privacy(form)) = &mut view.data {
                            form.set(key, value);
                        }
                    },
                    Self::save_privacy,
                    cx,
                )
                .children(self.status.clone().map(|message| hint(message, cx))),
            Load::Ready(SectionData::Security { devices, logins }) => self.security(devices, logins, cx),
            Load::Ready(SectionData::Balance(records)) => self.balance(records, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .text_color(rgb(palette.ink))
            .when(matches!(section, Section::Balance(_)), |col| {
                col.child(segmented_control(
                    "space-balance-kind",
                    ["硬币记录", "经验记录"],
                    Some(usize::from(section == Section::Balance(BalanceKind::Experience))),
                    false,
                    cx.listener(move |_, &index: &usize, _, cx| {
                        let next =
                            Section::Balance([BalanceKind::Coins, BalanceKind::Experience][index]);
                        if next != section {
                            cx.emit(SpaceAccountEvent::SelectSection(next));
                        }
                    }),
                    cx,
                ))
            })
            .child(content)
    }
}
