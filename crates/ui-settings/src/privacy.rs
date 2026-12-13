use std::num::NonZeroU64;

use app_core::{
    accounts::{Identity, Purpose},
    space::account::PrivacyKey,
};
use ui_account::{
    AccountView,
    privacy::{PrivacyForm, TITLE},
};
use ui_core::{accounts::AccountChanges, services::application, snapshot::Read};
use gpui_kit::{Context, Div, Entity, Render, Task, Window, div, prelude::*, rems};
use ui_core::watch_sync;
use ui_kit::ui::settings::{hint, row_inset, section, settings_switch};

use crate::{SettingsView, SettingsDetail};
impl gpui_kit::EventEmitter<crate::SettingsEvent> for CloudPrivacy {}

pub(super) const WATCH_SYNC: &str = "同步观看记录到 B 站";

impl SettingsView {
    pub(super) fn cloud_settings(&self, cx: &Context<Self>) -> Div {
        let name = self.account_view.read(cx).snapshot().ok().and_then(|saved| {
            let main = saved.selected(Purpose::Main);
            (main != Identity::Guest).then(|| saved.label(main))
        });
        let aside = name
            .as_ref()
            .map(|name| hint(format!("同步至 {name}"), cx).truncate().into_any_element());
        let rows = std::iter::once(self.cloud_privacy.clone().into_any_element())
            .chain(name.map(|_| self.message_settings.clone().into_any_element()));
        section(crate::Card::Cloud.heading(), aside, rows, cx)
    }

    pub(super) fn watch_sync_control(&self, cx: &Context<Self>) -> Div {
        let target = self.account_view.read(cx).snapshot().ok().and_then(|accounts| {
            let identity = accounts.selected(Purpose::History);
            matches!(identity, Identity::Saved(_)).then(|| accounts.label(identity))
        });
        let watch_sync_enabled = self.settings.watch_sync_enabled();
        let target =
            target.map_or_else(|| "未选择观看记录账号".to_owned(), |name| format!("同步至 {name}"));
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                hint(target, cx)
                    .max_w(rems(14.))
                    .truncate()
                    .when(!watch_sync_enabled, |label| label.invisible()),
            )
            .child(
                settings_switch("watch-sync-enabled", WATCH_SYNC, watch_sync_enabled, cx).on_change(
                    cx.listener(|view, &enabled, _, cx| {
                        view.settings_error = watch_sync::set_enabled(enabled, cx).err();
                        cx.notify();
                    }),
                ),
            )
    }
}

pub(super) fn matches(query: &str) -> bool {
    crate::Card::Cloud.heading().to_lowercase().contains(query)
        || TITLE.to_lowercase().contains(query)
        || "空间隐私".contains(query)
        || PrivacyKey::ALL.into_iter().any(|key| key.label().contains(query))
}

pub(crate) struct CloudPrivacy {
    pub(super) editing: bool,
    accounts: Entity<AccountView>,
    owner: Option<(NonZeroU64, u64)>,
    form: Read<PrivacyForm>,
    saving: Option<Task<()>>,
    error: Option<String>,
}

impl CloudPrivacy {
    pub(crate) fn new(accounts: Entity<AccountView>) -> Self {
        Self {
            editing: false,
            accounts,
            owner: None,
            form: Read::Idle,
            saving: None,
            error: None,
        }
    }

    fn account(&self, cx: &Context<Self>) -> Option<(NonZeroU64, u64)> {
        let identity = self.accounts.read(cx).snapshot().ok()?.selected(Purpose::Main);
        match identity {
            Identity::Saved(uid) => Some((uid, AccountChanges::revision(cx, Purpose::Main))),
            Identity::Guest => None,
        }
    }

    fn load(&mut self, uid: NonZeroU64, cx: &mut Context<Self>) {
        let api = application(cx);
        self.form = Read::Loading {
            _task: cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { api.own_space_client(uid)?.privacy().map(PrivacyForm::new) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.form = result.into();
                    cx.notify();
                });
            }),
        };
    }

    fn save(&mut self, _: &Window, cx: &mut Context<Self>) {
        let (Some((uid, _)), Read::Ready(form)) = (self.owner, &self.form) else {
            return;
        };
        let changes = form.changes();
        if changes.is_empty() || self.saving.is_some() || self.owner != self.account(cx) {
            return;
        }
        self.error = None;
        let api = application(cx);
        self.saving = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { api.own_space_client(uid)?.save_privacy(&changes) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.saving = None;
                match result {
                    Ok(()) => {
                        if let Read::Ready(form) = &mut view.form {
                            form.commit();
                        }
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for CloudPrivacy {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.account(cx);
        if owner != self.owner {
            self.owner = owner;
            self.saving = None;
            self.error = None;
            self.form = Read::Idle;
            if let Some((uid, _)) = owner {
                self.load(uid, cx);
            }
        }
        if self.editing {
            return self.editor(cx);
        }
        let summary = match &self.form {
            Read::Idle => return row_inset().child(hint("登录并选择主账号后可管理云端设置", cx)),
            Read::Loading { .. } => "加载中…".into(),
            Read::Failed(_) => "读取失败，点击查看".into(),
            Read::Ready(form) => form.summary(),
        };
        div().child(SettingsDetail::Privacy.entry(hint(summary, cx).truncate(), cx))
    }
}

impl CloudPrivacy {
    fn editor(&self, cx: &Context<Self>) -> Div {
        let status = match &self.form {
            Read::Idle => hint("登录并选择主账号后可管理空间隐私", cx),
            Read::Loading { .. } => hint("正在读取空间隐私…", cx),
            Read::Failed(error) => div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(hint(format!("无法读取空间隐私。{error}"), cx))
                .child(crate::ui::button("retry-cloud-privacy", "重试", false).on_click(cx.listener(
                    |view, _, _, cx| {
                        if let Some((uid, _)) = view.owner {
                            view.load(uid, cx);
                            cx.notify();
                        }
                    },
                ))),
            Read::Ready(form) => {
                return form
                    .render(
                        self.saving.is_some(),
                        |view, key, value| {
                            if let Read::Ready(form) = &mut view.form {
                                form.set(key, value);
                                view.error = None;
                            }
                        },
                        Self::save,
                        cx,
                    )
                    .children(self.error.as_ref().map(|error| hint(format!("保存失败。{error}"), cx)));
            }
        };
        section(TITLE, None, [row_inset().child(status)], cx)
    }
}
