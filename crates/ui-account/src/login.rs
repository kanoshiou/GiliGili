use std::{
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::accounts::{
    Identity, LoginRequest, LoginTarget, Purpose, QrChallenge, Session,
    auth::{QrProgress, QrState},
};
use gpui_kit::{
    App, Context, Div, Entity, RenderImage, Subscription, Task, Window,
    base::input::InputState,
    component::{
        Disableable, WindowExt,
        alert::Alert,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::Input,
        notification::{Notification, NotificationDelivery},
    },
    div, img,
    prelude::*,
    px, rgb,
};
use image::{DynamicImage, Frame, GrayImage, ImageFormat, Luma};
use qrcode::QrCode;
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
    window.open_dialog(cx, move |dialog, window, _| {
        let close_button = login.downgrade();
        let on_close = close_button.clone();
        ui::dialog(dialog, window, DialogSize::Small)
            .title("登录哔哩哔哩")
            .close_button(false)
            .on_ok(|_, _, _| false)
            .child(login.clone())
            .footer(
                div().flex().justify_end().child(
                    Button::new("close-login-dialog")
                        .label("关闭")
                        .on_click(move |_, window, cx| {
                            let _ = close_button.update(cx, |login, cx| login.cancel(window, cx));
                            window.close_dialog(cx);
                        }),
                ),
            )
            .on_close(move |_, window, cx| {
                let _ = on_close.update(cx, |login, cx| login.cancel(window, cx));
            })
    });
}

pub(super) struct Login {
    intent: Option<LoginIntent>,
    method: Method,
    cookie: Entity<InputState>,
    qr: QrState<QrImage>,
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
    pixels: Arc<GrayImage>,
}

impl Login {
    fn new(intent: LoginIntent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut login = Self {
            intent: Some(intent),
            method: Method::Qr,
            cookie: cx
                .new(|cx| InputState::new(window, cx).placeholder("粘贴 B 站 Cookie").masked(true)),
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
        let pixels = QrCode::new(link.as_bytes())
            .map_err(|_| "无法绘制登录二维码".to_owned())?
            .render::<Luma<u8>>()
            .min_dimensions(204, 204)
            .build();
        let render = DynamicImage::ImageLuma8(pixels.clone()).into_rgba8();
        Ok(Self {
            link,
            image: Arc::new(RenderImage::new(smallvec![Frame::new(render)])),
            pixels: Arc::new(pixels),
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

    fn start_qr(&mut self, window: &Window, cx: &mut Context<Self>) {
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
            if view
                .update_in(cx, |this, _, cx| {
                    this.qr = QrState::ready(image, challenge.expires_at());
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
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

    fn save_qr(&mut self, pixels: Arc<GrayImage>, window: &Window, cx: &mut Context<Self>) {
        let directory = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
        let path = cx.prompt_for_new_path(&directory, Some("bilibili-login.png"));
        self.saving_qr = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match path.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            pixels
                                .save_with_format(&path, ImageFormat::Png)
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
        let palette = Palette::current(window, cx);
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
            .gap(px(16.))
            .min_h_0()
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
            .child(
                div().flex().justify_center().child(
                    Button::new("other-login-method")
                        .ghost()
                        .label(other_label)
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.method = other_method;
                            view.notice = None;
                            match other_method {
                                Method::Qr => {
                                    view.cookie.update(cx, |input, cx| input.set_value("", window, cx));
                                    view.start_qr(window, cx);
                                }
                                Method::Cookie => {
                                    view.cancel_qr();
                                    view.cookie.update(cx, |input, cx| input.focus(window, cx));
                                }
                            }
                            cx.notify();
                        })),
                ),
            )
            .when(busy, |form| form.child(muted(palette, "正在验证 Cookie…")))
            .children(self.notice.as_ref().map(|status| muted(palette, status.clone())))
    }
}

impl Login {
    fn qr_form(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let size = px(204.);
        let placeholder = || {
            div()
                .size(size)
                .rounded(px(4.))
                .bg(palette.subtle_fill())
                .flex()
                .items_center()
                .justify_center()
        };
        let mut qr = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(muted(palette, "扫码后可使用账号的 Web 端、桌面端和 App 端推荐。").text_center());
        qr = match &self.qr {
            QrState::Idle => qr.child(placeholder().child("二维码不可用")),
            QrState::Loading => qr.child(placeholder().child("正在获取二维码…")),
            QrState::Expired => qr.child(placeholder().child("二维码已过期")),
            QrState::Ready { content: image, expires_at, scanned } => {
                let link = image.link.clone();
                let pixels = image.pixels.clone();
                let remaining = expires_at.saturating_duration_since(Instant::now()).as_secs();
                let status = if *scanned {
                    "已扫码，请在哔哩哔哩 App 确认"
                } else {
                    "请用哔哩哔哩 App 扫码"
                };
                qr.child(img(image.image.clone()).size(size))
                    .child(muted(palette, format!("{status} · 剩余 {remaining} 秒")))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(ui::feedback::copy_button(
                                "copy-login-link",
                                "复制链接",
                                link,
                                |button| button,
                            ))
                            .child(
                                button("save-login-qr", "保存二维码", false, self.saving_qr.is_some())
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.save_qr(pixels.clone(), window, cx)
                                    })),
                            ),
                    )
            }
        };
        qr.child(
            button("refresh-login-code", "刷新二维码", false, matches!(self.qr, QrState::Loading))
                .on_click(cx.listener(|view, _, window, cx| view.start_qr(window, cx))),
        )
    }
}
