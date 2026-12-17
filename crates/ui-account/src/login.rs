mod qr;

use std::{
    io::Cursor,
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::accounts::{
    Identity, LoginRequest, LoginTarget, Purpose, QrChallenge, Session,
    auth::{QrProgress, QrState},
};
use gpui_kit::{
    App, ClipboardItem, FocusHandle, FontWeight, Context, Div, Entity, Image, ImageFormat, RenderImage,
    Subscription, Task, Window,
    assets::IconName,
    base::input::InputState,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, WindowExt,
        alert::Alert,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        checkbox::Checkbox,
        input::Input,
        menu::{ContextMenuExt, PopupMenuItem},
        notification::{Notification, NotificationDelivery},
    },
    div, canvas,
    prelude::*,
    px, rgb, rgba,
};
use image::Frame;
use smallvec::smallvec;

use ui_core::{
    accounts::AccountChanges,
    services::{CurrentSettings, application},
    watch_sync,
};
use ui_kit::ui::{self, DialogSize, Palette};

use super::{Resume, button, muted};

#[derive(Clone, Copy)]
enum Method {
    Qr,
    Cookie,
}

pub(super) enum LoginIntent {
    Add,
    Refresh(NonZeroU64),
    ForPurpose(LoginTarget, Option<Resume>),
}

impl LoginIntent {
    fn request(&self) -> LoginRequest {
        match self {
            Self::Add => LoginRequest::Add,
            Self::Refresh(uid) => LoginRequest::Refresh(*uid),
            Self::ForPurpose(target, _) => LoginRequest::ForPurpose(*target),
        }
    }
}

pub(super) fn open(intent: LoginIntent, window: &mut Window, cx: &mut App) {
    let login = cx.new(|cx| Login::new(intent, window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let on_close = login.downgrade();
        ui::dialog(dialog, window, DialogSize::Small)
            .max_w(px(352.))
            .when(cx.theme().is_dark(), |dialog| {
                dialog
                    .bg(rgb(0x18191c))
                    .border_color(rgb(0x2a2c32))
                    .text_color(rgb(0xf3f4f6))
            })
            .px(px(16.))
            .pt(px(14.))
            .pb_0()
            .rounded(px(12.))
            .title("登录哔哩哔哩")
            .on_ok(|_, _, _| false)
            .child(login.clone())
            .on_close(move |_, window, cx| {
                let _ = on_close.update(cx, |login, cx| login.cancel(window, cx));
            })
    });
}

pub(super) struct Login {
    intent: Option<LoginIntent>,
    method: Method,
    cookie: Entity<InputState>,
    form_focus: FocusHandle,
    qr_focus: FocusHandle,
    qr: QrState<Entity<QrImage>>,
    polling: Option<Task<()>>,
    importing_cookie: Option<Task<()>>,
    saving_qr: Option<Task<()>>,
    watch_sync_choice: Option<bool>,
    notice: Option<String>,
    _watch_sync_events: [Subscription; 2],
}

struct QrImage {
    link: String,
    image: Arc<RenderImage>,
    png: Arc<Image>,
}

impl Login {
    fn new(intent: LoginIntent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut login = Self {
            intent: Some(intent),
            method: Method::Qr,
            cookie: cx
                .new(|cx| InputState::new(window, cx).placeholder("粘贴 B 站 Cookie").masked(true)),
            form_focus: cx.focus_handle(),
            qr_focus: cx.focus_handle().tab_stop(true),
            qr: QrState::Idle,
            polling: None,
            importing_cookie: None,
            saving_qr: None,
            watch_sync_choice: None,
            notice: None,
            _watch_sync_events: [
                cx.observe_global::<AccountChanges>(Self::clear_stale_watch_sync_offer),
                cx.observe_global::<CurrentSettings>(Self::clear_stale_watch_sync_offer),
            ],
        };
        login.start_qr(window, cx);
        login
    }

    fn offers_watch_sync(&self, cx: &App) -> bool {
        watch_sync::onboarding_pending(cx)
            && self.intent.as_ref().is_some_and(|intent| {
                application(cx)
                    .accounts()
                    .and_then(|store| store.preview_login(intent.request()))
                    .is_ok_and(|assignment| assignment.binds_guest_history())
            })
    }

    fn clear_stale_watch_sync_offer(&mut self, cx: &mut Context<Self>) {
        if self.watch_sync_choice.is_some() && !self.offers_watch_sync(cx) {
            self.watch_sync_choice = None;
            cx.notify();
        }
    }

    fn cancel_qr(&mut self) {
        self.polling = None;
        self.qr = QrState::Idle;
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.intent = None;
        self.cancel_qr();
        self.importing_cookie = None;
        self.saving_qr = None;
        self.watch_sync_choice = None;
        self.cookie.update(cx, |input, cx| input.set_value("", window, cx));
    }
}

impl QrImage {
    fn new(challenge: &QrChallenge) -> Result<Self, String> {
        let link = challenge.url().to_string();
        let mut render = qr::render(&link).ok_or_else(|| "无法绘制登录二维码".to_owned())?;
        let mut png = Cursor::new(Vec::new());
        render
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|_| "无法编码登录二维码".to_owned())?;
        for pixel in render.as_chunks_mut::<4>().0 {
            gpui::swap_rgba_pa_to_bgra(pixel);
        }
        Ok(Self {
            link,
            image: Arc::new(RenderImage::new(smallvec![Frame::new(render)])),
            png: Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())),
        })
    }
}

impl Login {
    fn store_session(
        &mut self,
        session: &Session,
        watch_sync_choice: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(intent) = self.intent.as_ref() else {
            return;
        };
        let saved = application(cx).accounts().and_then(|store| {
            let outcome = store.login(intent.request(), session)?;
            Ok((store, outcome))
        });
        let (store, outcome) = match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };

        let intent = self.intent.take();
        self.cancel(window, cx);
        AccountChanges::notify(cx, None);
        let watch_sync_save_failed = watch_sync_choice
            .filter(|_| outcome.bound_guest_history && watch_sync::onboarding_pending(cx))
            .is_some_and(|enabled| watch_sync::set_enabled(enabled, cx).is_err());
        window.close_dialog(cx);
        match intent {
            Some(LoginIntent::Add) => {
                let account = session.account();
                let identity = Identity::Saved(account.mid);
                let offer_recommendations = store
                    .selected(Purpose::Recommendations)
                    .is_ok_and(|selected| selected != identity);
                window.push_notification(
                    Notification::success(format!("已保存 {}", account.name))
                        .delivery(NotificationDelivery::InApp)
                        .when(offer_recommendations, |notification| {
                            notification.action(move |_, _, cx| {
                                button(
                                    "use-saved-recommendation-account",
                                    "用于推荐与搜索",
                                    false,
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |notification, _, window, cx| {
                                        let result = application(cx).accounts().and_then(|store| {
                                            AccountChanges::switch(
                                                store.as_ref(),
                                                Some(Purpose::Recommendations),
                                                identity,
                                                cx,
                                            )
                                        });
                                        match result {
                                            Ok(()) => {
                                                notification.dismiss(window, cx);
                                                window.push_notification("已切换推荐与搜索账号", cx);
                                            }
                                            Err(error) => window.push_notification(
                                                format!("无法切换推荐与搜索账号。{error}"),
                                                cx,
                                            ),
                                        }
                                    },
                                ))
                            })
                        }),
                    cx,
                );
            }
            Some(LoginIntent::Refresh(_)) => {
                window.push_notification(format!("已刷新 {} 的会话", session.account().name), cx);
            }
            Some(LoginIntent::ForPurpose(_, Some(resume))) => window.defer(cx, resume),
            Some(LoginIntent::ForPurpose(_, None)) => {
                window.push_notification(format!("已登录 {}", session.account().name), cx);
            }
            None => {}
        }
        if watch_sync_save_failed {
            window.push_notification(
                Notification::warning("已登录，但无法保存观看记录同步设置。请在设置中重试。")
                    .delivery(NotificationDelivery::InApp),
                cx,
            );
        }
    }

    fn login_with_cookie(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.importing_cookie.is_some() {
            return;
        }
        self.notice = None;
        let cookie = self.cookie.read(cx).value().to_string();
        let app = application(cx);
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { app.authentication().import_cookie(&cookie) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.importing_cookie = None;
                match result {
                    Ok(session) => view.store_session(&session, None, window, cx),
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        });
        self.importing_cookie = Some(task);
        cx.notify();
    }

    fn start_qr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form_focus.contains_focused(window, cx) {
            self.form_focus.focus(window, cx);
        }
        self.cancel_qr();
        self.qr = QrState::Loading;
        self.notice = None;
        let app = application(cx);
        self.watch_sync_choice = self
            .offers_watch_sync(cx)
            .then_some(self.watch_sync_choice.unwrap_or(true));
        self.polling = Some(cx.spawn_in(window, async move |view, cx| {
            let executor = cx.background_executor().clone();
            let begin_app = app.clone();
            let begin = executor
                .spawn(async move {
                    let challenge = begin_app
                        .authentication()
                        .begin_qr()
                        .map_err(|error| error.to_string())?;
                    let image = QrImage::new(&challenge)?;
                    Ok::<_, String>((Arc::new(challenge), image))
                })
                .await;
            let (challenge, image) = match begin {
                Ok(value) => value,
                Err(error) => {
                    let _ = view.update_in(cx, |this, _, cx| {
                        this.cancel_qr();
                        this.notice = Some(error);
                        cx.notify();
                    });
                    return;
                }
            };
            let deadline = challenge.expires_at();
            let Ok(_countdown) = view.update(cx, |this, cx| {
                let image = cx.new(|cx| {
                    cx.on_release(|qr: &mut QrImage, cx| {
                        let image = qr.image.clone();
                        cx.defer(move |cx| cx.drop_image(image, None));
                    })
                    .detach();
                    image
                });
                this.qr = QrState::ready(image, deadline);
                cx.notify();
                cx.spawn(async move |view, cx| {
                    while Instant::now() < deadline {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        if view.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                })
            }) else {
                return;
            };
            loop {
                executor.timer(Duration::from_secs(2)).await;
                let poll_app = app.clone();
                let challenge = challenge.clone();
                let result = executor
                    .spawn(async move { poll_app.authentication().poll_qr(&challenge) })
                    .await;
                let waiting = view.update_in(cx, |this, window, cx| {
                    let waiting = match this.qr.advance(result) {
                        QrProgress::Waiting => true,
                        QrProgress::Expired => false,
                        QrProgress::Confirmed(session) => {
                            this.store_session(&session, this.watch_sync_choice, window, cx);
                            false
                        }
                        QrProgress::Failed(error) => {
                            this.notice = Some(error.to_string());
                            false
                        }
                    };
                    if !waiting {
                        this.polling = None;
                    }
                    cx.notify();
                    waiting
                });
                if !matches!(waiting, Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn save_qr(&mut self, png: Arc<Image>, window: &Window, cx: &mut Context<Self>) {
        let directory = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
        let path = cx.prompt_for_new_path(&directory, Some("bilibili-login.png"));
        self.saving_qr = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match path.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            std::fs::write(&path, png.bytes())
                                .map(|()| path)
                                .map_err(|error| format!("无法保存二维码：{error}"))
                        })
                        .await
                }
                Ok(Ok(None)) | Err(_) => {
                    let _ = view.update_in(cx, |this, _, cx| {
                        this.saving_qr = None;
                        cx.notify();
                    });
                    return;
                }
                Ok(Err(_)) => Err("无法打开保存对话框".into()),
            };
            let _ = view.update_in(cx, |this, window, cx| {
                this.saving_qr = None;
                match result {
                    Ok(path) => {
                        this.notice = None;
                        window.push_notification(format!("二维码已保存到 {}", path.display()), cx);
                    }
                    Err(error) => this.notice = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Login {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut palette = Palette::current(window, cx);
        if palette.is_dark() {
            palette.ink = 0xf3f4f6;
            palette.muted = 0x9ca3af;
            palette.meta = 0x6b7280;
            palette.border = 0x26282e;
            palette.accent = qr::BLUE;
        }
        let busy = self.importing_cookie.is_some();
        let (other_method, other_label) = match self.method {
            Method::Qr => (Method::Cookie, "更多登录方式"),
            Method::Cookie => (Method::Qr, "返回扫码登录"),
        };
        let content = match self.method {
            Method::Qr => self.qr_form(palette, cx),
            Method::Cookie => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    Alert::warning(
                        "cookie-login-warning",
                        "导入 Cookie 后可按账号获取 Web 和桌面端推荐。要使用账号的 App 端推荐，请扫码登录。",
                    )
                    .banner()
                    .bg(rgb(palette.warning.tint))
                    .border_0()
                    .border_l_1()
                    .border_color(rgb(palette.warning.ink))
                    .rounded(px(0.))
                    .px(px(12.))
                    .py(px(8.))
                    .text_color(rgb(palette.warning.ink))
                    .text_size(px(14.))
                    .line_height(px(22.)),
                )
                .child(
                    Input::new(&self.cookie)
                        .disabled(busy)
                        .accessibility_id("bilibili-cookie"),
                )
                .child(div().flex().justify_end().child(
                    button("cookie-login", "验证并登录", true, busy).on_click(
                        cx.listener(|view, _, window, cx| view.login_with_cookie(window, cx)),
                    ),
                )),
        };
        let watch_sync_choice = self
            .watch_sync_choice
            .filter(|_| matches!(self.method, Method::Qr) && watch_sync::onboarding_pending(cx));
        div()
            .flex()
            .flex_col()
            .track_focus(&self.form_focus)
            .gap(px(12.))
            .min_h_0()
            .mx(px(-16.))
            .border_t_1()
            .border_color(rgb(palette.border))
            .pt(px(20.))
            .px(px(24.))
            .text_color(rgb(palette.ink))
            .children(self.intent.as_ref().and_then(|intent| match intent {
                LoginIntent::Add => None,
                LoginIntent::Refresh(uid) => Some(muted(palette, format!("请重新登录 UID {uid}。"))),
                LoginIntent::ForPurpose(target, resume) => {
                    let purpose = target.purpose.label();
                    Some(muted(
                        palette,
                        match target.identity {
                            Identity::Guest if resume.is_some() => {
                                format!("登录后将此账号用于「{purpose}」，并继续原操作。")
                            }
                            Identity::Guest => format!("登录后将此账号用于「{purpose}」。"),
                            Identity::Saved(uid) => {
                                format!("请为「{purpose}」重新登录 UID {uid}，以继续原操作。")
                            }
                        },
                    ))
                }
            }))
            .child(div().id("login-form").min_h_0().overflow_y_scroll().child(content))
            .children(watch_sync_choice.map(|enabled| {
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap_1()
                    .child(
                        Checkbox::new("login-watch-sync")
                            .label("同步播放进度到 B 站观看记录")
                            .checked(enabled)
                            .on_change(cx.listener(|view, checked: &bool, _, cx| {
                                view.watch_sync_choice = Some(*checked);
                                cx.notify();
                            })),
                    )
                    .child(muted(palette, "从下次播放生效，不补传旧记录，可随时关闭"))
            }))
            .when(busy, |form| form.child(muted(palette, "正在验证 Cookie…")))
            .children(self.notice.as_ref().map(|status| muted(palette, status.clone())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mx(px(-24.))
                    .mt(px(8.))
                    .px(px(16.))
                    .h(px(42.))
                    .flex_none()
                    .rounded_b(px(11.))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(if palette.is_dark() {
                        0x141518
                    } else {
                        palette.chrome
                    }))
                    .child(
                        Button::new("other-login-method")
                            .small()
                            .icon(match self.method {
                                Method::Qr => IconName::Repeat2,
                                Method::Cookie => IconName::ArrowLeft,
                            })
                            .custom(ghost(palette, cx))
                            .px_0()
                            .accessibility_label(other_label)
                            .child(div().text_size(px(12.)).child(other_label))
                            .when(matches!(self.method, Method::Qr), |button| {
                                button.child(Icon::new(IconName::ChevronRight).size(px(12.)))
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.method = other_method;
                                view.notice = None;
                                match other_method {
                                    Method::Qr => {
                                        view.cookie
                                            .update(cx, |input, cx| input.set_value("", window, cx));
                                        view.start_qr(window, cx);
                                    }
                                    Method::Cookie => {
                                        view.cancel_qr();
                                        view.cookie.update(cx, |input, cx| input.focus(window, cx));
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(palette.meta))
                            .font_family(cx.theme().mono_font_family.clone())
                            .child("Esc 关闭"),
                    ),
            )
    }
}

fn ghost(palette: Palette, cx: &App) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(rgba(0).into())
        .foreground(rgb(palette.muted).into())
        .hover(rgba(0).into())
        .hover_foreground(rgb(palette.accent).into())
        .active(palette.selection_fill().into())
        .shadow(false)
}

impl Login {
    fn qr_form(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let refresh = |button: Button| {
            button.on_click(cx.listener(|view, _, window, cx| view.start_qr(window, cx)))
        };
        let size = px(qr::SIZE as f32);
        let radius = px(14.);
        let card = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(size)
            .rounded(radius)
            .bg(palette.subtle_fill());
        let image = |image: Arc<RenderImage>| {
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let _ = window.paint_image(bounds, bounds, radius.into(), image, 0, false);
                },
            )
            .size(size)
        };
        let overlay = || {
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_size(px(14.))
                .bg(rgba(0x18191cd9))
                .text_color(rgb(0xf3f4f6))
        };
        let form = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .child(muted(palette, "扫码后可使用 Web、桌面端与 App 个性推荐").text_center());
        let now = Instant::now();
        let mut details = None;
        let card = match &self.qr {
            QrState::Loading => {
                details = Some(div().h(px(46.)));
                card.child(muted(palette, "正在获取二维码…"))
            }
            QrState::Idle => {
                card.flex_col()
                    .gap_2()
                    .child(muted(palette, "二维码不可用"))
                    .child(refresh(
                        Button::new("retry-login-code")
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重新获取"),
                    ))
            }
            QrState::Ready { content: qr, expires_at, scanned } if *expires_at > now => {
                let remaining = expires_at.duration_since(now).as_secs_f32().ceil() as u64;
                let countdown = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(muted(palette, "剩余"))
                    .child(
                        muted(palette, format!("{remaining}s"))
                            .font_family(cx.theme().mono_font_family.clone())
                            .w(px(31.))
                            .text_right(),
                    )
                    .child(refresh(
                        ui::page::icon_button("refresh-login-code", IconName::RefreshCw, "刷新二维码")
                            .custom(ghost(palette, cx))
                            .xsmall(),
                    ));
                details = Some(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.))
                        .min_h(px(46.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if *scanned {
                                    "等待手机确认登录"
                                } else {
                                    "请使用哔哩哔哩 App 扫码登录"
                                }),
                        )
                        .child(countdown),
                );
                let card = card.child(image(qr.read(cx).image.clone()));
                if !scanned {
                    return form.child(self.qr_menu(card, qr, palette, cx)).children(details);
                }
                card.child(
                    overlay()
                        .child(Icon::new(IconName::Check).size(px(40.)).text_color(rgb(qr::BLUE)))
                        .child("扫码成功")
                        .child(div().text_size(px(12.)).child("请在手机端点击确认")),
                )
            }
            QrState::Expired(qr) | QrState::Ready { content: qr, .. } => {
                card.child(image(qr.read(cx).image.clone())).child(
                    overlay().child("二维码已过期").child(refresh(
                        Button::new("refresh-expired-code")
                            .small()
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(rgb(qr::BLUE).into())
                                    .foreground(rgb(0x18191c).into())
                                    .hover(rgb(0x79c4ff).into())
                                    .active(rgb(0x389cef).into()),
                            )
                            .icon(IconName::RefreshCw)
                            .bg(rgb(qr::BLUE))
                            .label("点击刷新"),
                    )),
                )
            }
        };
        form.child(card).children(details)
    }

    fn qr_menu(
        &self,
        card: Div,
        qr: &Entity<QrImage>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let id = qr.entity_id();
        let saving = self.saving_qr.is_some();
        card.id(("login-qr", id))
            .track_focus(&self.qr_focus)
            .role(gpui_kit::accesskit::Role::Image)
            .aria_label("登录二维码，按 Shift+F10 复制或保存")
            .focus_visible(move |style| style.border_2().border_color(rgb(palette.accent)))
            .context_menu(move |menu, _, _| {
                let item = |label, icon, action: QrAction| {
                    let view = view.clone();
                    PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| {
                        let _ = view.update(cx, |view, cx| {
                            let QrState::Ready { content, expires_at, scanned: false } = &view.qr else {
                                return;
                            };
                            if content.entity_id() != id || *expires_at <= Instant::now() {
                                return;
                            }
                            let qr = content.read(cx);
                            match action {
                                QrAction::CopyImage => {
                                    cx.write_to_clipboard(ClipboardItem::new_image(&qr.png))
                                }
                                QrAction::Save if view.saving_qr.is_none() => {
                                    view.save_qr(qr.png.clone(), window, cx)
                                }
                                QrAction::Save => {}
                                QrAction::CopyLink => {
                                    cx.write_to_clipboard(ClipboardItem::new_string(qr.link.clone()))
                                }
                            }
                        });
                    })
                };
                menu.item(ui::feedback::copy_menu_item(item(
                    "复制二维码图片",
                    IconName::Copy,
                    QrAction::CopyImage,
                )))
                .item(item("保存二维码图片…", IconName::Download, QrAction::Save).disabled(saving))
                .separator()
                .item(ui::feedback::copy_menu_item(item(
                    "复制登录链接",
                    IconName::Link2,
                    QrAction::CopyLink,
                )))
            })
    }
}

#[derive(Clone, Copy)]
enum QrAction {
    CopyImage,
    Save,
    CopyLink,
}
