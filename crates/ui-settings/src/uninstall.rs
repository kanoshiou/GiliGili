use ui_core::services::DataWork;

use std::io;

use app_core::backup::{UninstallData, UninstallScope};
use gpui_kit::{
    App, Div, Context, Entity, WeakEntity, Window,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
    },
    div,
    prelude::*,
    px,
};
use platform::uninstall::{Removal, Target};

use super::updates::AppUpdate;
use crate::{
    local_data,
    ui::{
        self,
        settings::{section, hint},
    },
};

pub(super) const TITLE: &str = "卸载 GiliGili";
pub(super) const BUTTON_LABEL: &str = "卸载应用";

fn busy(cx: &App) -> bool {
    DataWork::busy(cx) || AppUpdate::installing(cx)
}

pub(super) struct Uninstall {
    target: Target,
    scope: UninstallScope,
    sizes: Option<Sizes>,
    handoff: Handoff,
}

struct Sizes {
    logs: io::Result<u64>,
    configuration: io::Result<u64>,
}

enum Handoff {
    Ready,
    Starting,
    Failed(String),
}

pub(super) fn load(target: Target, cx: &mut App) -> Entity<Uninstall> {
    let state = cx.new(|_| Uninstall {
        target,
        scope: UninstallScope::default(),
        sizes: None,
        handoff: Handoff::Ready,
    });
    let loading = state.downgrade();
    let local = local_data(cx);
    let sizes = cx.background_executor().spawn(async move {
        Sizes {
            logs: local.uninstall_data_size(UninstallData::CacheAndLogs),
            configuration: local.uninstall_data_size(UninstallData::Configuration),
        }
    });
    cx.spawn(async move |cx| {
        let sizes = sizes.await;
        let _ = loading.update(cx, |state, cx| {
            state.sizes = Some(sizes);
            cx.notify();
        });
    })
    .detach();

    state
}

impl Uninstall {
    pub(super) fn starting(&self) -> bool {
        matches!(self.handoff, Handoff::Starting)
    }
}

impl Render for Uninstall {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = &*self;
        let starting = model.starting();
        let state = cx.entity();
        let submit = state.downgrade();
        let (intro, action, removal_label) = match model.target.removal() {
            Removal::Trash => (
                format!("退出后将 {} 移至废纸篓，并清理勾选的数据。", model.target.name()),
                "卸载并退出",
                "移至废纸篓",
            ),
            Removal::Reveal => (
                "退出后将清理勾选的数据，并在访达中定位应用以手动移除。".to_owned(),
                "退出并在访达中显示",
                "手动移除",
            ),
            Removal::Installer => (
                "退出后将先清理勾选的数据，再打开 Windows 卸载程序确认移除应用。".to_owned(),
                "退出并打开卸载程序",
                "由卸载程序移除",
            ),
            Removal::Package => (
                "退出后将清理勾选的数据，再由 Windows 移除应用包。Windows 还可能清理它管理的应用数据。".to_owned(),
                "卸载并退出",
                "由 Windows 移除",
            ),
            Removal::AppImage => (
                "退出后会清理勾选的数据，以及 GiliGili 为此镜像创建的桌面关联。随后可在文件管理器中手动移除 AppImage。".to_owned(),
                "退出并定位 AppImage",
                "手动移除",
            ),
        };
        let options = {
            let sizes = model.sizes.as_ref();
            let cache = state.downgrade();
            let config = state.downgrade();
            [
                option(
                    Checkbox::new("uninstall-bundle")
                        .label("应用程序本体（必选）")
                        .checked(true)
                        .disabled(true),
                    model.target.name(),
                    removal_label.to_owned(),
                    cx,
                ),
                option(
                    Checkbox::new("uninstall-cache")
                        .label("缓存与运行日志")
                        .checked(model.scope.cache_and_logs)
                        .disabled(starting)
                        .on_click(move |checked, _, cx| {
                            let _ = cache.update(cx, |model, cx| {
                                model.scope.cache_and_logs = *checked;
                                cx.notify();
                            });
                        }),
                    "清理错误日志。图片与网络缓存随退出释放",
                    size_label(sizes.map(|sizes| &sizes.logs)),
                    cx,
                ),
                option(
                    Checkbox::new("uninstall-config")
                        .label("用户配置与登录数据")
                        .checked(model.scope.configuration)
                        .disabled(starting)
                        .on_click(move |checked, _, cx| {
                            let _ = config.update(cx, |model, cx| {
                                model.scope.configuration = *checked;
                                cx.notify();
                            });
                        }),
                    "账号凭证、偏好设置、过滤规则与本地历史",
                    size_label(sizes.map(|sizes| &sizes.configuration)),
                    cx,
                ),
            ]
        };
        let page = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().child(intro))
            .child(section("移除内容", None, options, cx));
        let note = div().min_h(px(33.)).pt_2().when(model.scope.configuration, |note| {
            note.child(hint("清理后无法恢复，可在「数据」页先导出 ZIP 备份。", cx))
        });
        page.child(
            note.when(busy(cx), |note| note.child(hint("请等待更新或数据操作完成后再卸载。", cx)))
                .when_some(
                    match &model.handoff {
                        Handoff::Failed(error) => Some(error),
                        _ => None,
                    },
                    |note, error| note.child(hint(error.clone(), cx).text_color(cx.theme().danger)),
                ),
        )
        .child(
            div().flex().justify_end().child(
                Button::new("confirm-uninstall")
                    .danger()
                    .label(if starting { "正在准备" } else { action })
                    .disabled(starting || busy(cx))
                    .on_click(move |_, _, cx| start(&submit, cx)),
            ),
        )
    }
}

fn start(state: &WeakEntity<Uninstall>, cx: &mut App) {
    let _ = state.update(cx, |model, cx| {
        if busy(cx) || matches!(model.handoff, Handoff::Starting) {
            return;
        }
        model.handoff = Handoff::Starting;
        cx.notify();
        let target = model.target.clone();
        let scope = model.scope;
        let launch = cx.background_executor().spawn(async move { target.launch(scope) });
        cx.spawn(async move |state, cx| match launch.await {
            Ok(()) => cx.update(|cx| cx.quit()),
            Err(error) => {
                let _ = state.update(cx, |model, cx| {
                    local_data(cx).record_error("无法启动卸载", &error.to_string());
                    model.handoff = Handoff::Failed(format!("无法启动卸载进程。{error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    });
}

fn size_label(size: Option<&io::Result<u64>>) -> String {
    match size {
        None => "正在计算".to_owned(),
        Some(Ok(bytes)) => ui::format_bytes(*bytes),
        Some(Err(_)) => "无法读取大小".to_owned(),
    }
}

fn option(
    checkbox: Checkbox,
    detail: impl Into<gpui_kit::SharedString>,
    status: String,
    cx: &App,
) -> Div {
    div()
        .flex()
        .justify_between()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .child(
            div()
                .min_w_0()
                .child(checkbox.small())
                .child(hint(detail, cx).pl(px(24.))),
        )
        .child(hint(status, cx).flex_none().font_features(ui::tabular_numbers()))
}
