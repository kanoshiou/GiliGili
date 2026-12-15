use gpui_kit::{App, Context, Result, Task, Window, component::TitleBar, prelude::*};

use crate::MainView;

#[cfg(target_os = "macos")]
pub(crate) mod app_menu;
pub(crate) mod shell;

pub(crate) type Desktop = platform::desktop::Desktop<MainView>;

impl platform::desktop::DesktopView for MainView {
    type TrayAction = shell::ShellAction;

    fn tray_content(main_frontmost: bool, cx: &App) -> platform::desktop::TrayContent<Self::TrayAction> {
        shell::tray_content(main_frontmost, cx)
    }

    #[cfg(windows)]
    fn tray_menu_is_dark(cx: &App) -> bool {
        use gpui_kit::component::ThemeMode;

        let theme = &cx.global::<crate::CurrentSettings>().0.theme;
        theme.effective_mode(cx.window_appearance()) == ThemeMode::Dark
    }

    fn on_tray_action(action: Self::TrayAction, cx: &mut App) {
        shell::dispatch(action, cx);
    }

    fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Self::attach_window(self, window, cx);
    }

    fn prepare_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Self::prepare_window_close(self, window, cx);
    }

    fn window_hidden(&mut self, window: &Window, cx: &mut Context<Self>) {
        ui_core::playback::SuspendedPlayback::release_for_window(window.window_handle().window_id(), cx);
    }

    fn all_windows_hidden(cx: &mut App) {
        cx.set_global(ui_core::services::ReclaimCaches);
    }

    fn open_target(
        &mut self,
        target: platform::desktop::links::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use platform::desktop::links::Target;

        match target {
            Target::Link(target) => {
                self.open_link_target(&target, window, cx);
            }
            Target::LocalVideo(path) => self.open_local_video(path, window, cx),
        }
    }
}

pub(crate) fn open_browser(cx: &mut App) -> Task<Result<()>> {
    open_browser_with_link(None, cx)
}

pub(crate) fn open_browser_with_link(
    target: Option<app_core::links::LinkTarget>,
    cx: &mut App,
) -> Task<Result<()>> {
    let accounts = crate::application(cx)
        .accounts()
        .and_then(|store| ui_account::SavedAccounts::read(store.as_ref()));
    let startup = MainView::prepare(None, accounts, cx);
    Desktop::open_browser(cx, move |window, cx| {
        cx.new(|cx| {
            let view = MainView::new(startup, None, false, window, cx);
            if let Some(target) = target {
                cx.defer_in(window, move |view, window, cx| {
                    view.open_link_target(&target, window, cx);
                });
            }
            view
        })
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn button_layout(cx: &App) -> gpui_kit::WindowButtonLayout {
    cx.button_layout()
        .filter(|layout| layout.left.iter().chain(&layout.right).flatten().count() == 3)
        .unwrap_or_else(gpui_kit::WindowButtonLayout::linux_default)
}

pub(crate) fn titlebar(window: &Window, cx: &App) -> Option<TitleBar> {
    if window.is_fullscreen() || !Desktop::draws_custom_titlebar(window, cx) {
        return None;
    }
    let bar = TitleBar::new();
    #[cfg(target_os = "linux")]
    let bar = bar.button_layout(button_layout(cx));
    Some(bar.on_close_window(|_, window, cx| Desktop::close_window(window, cx)))
}
