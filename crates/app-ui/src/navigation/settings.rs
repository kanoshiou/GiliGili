use gpui_kit::{App, AppContext, Context, Entity, Subscription, Window};
use ui_core::{actions::OpenSettings, navigation::SettingsSection};
use ui_settings::{SettingsEvent, SettingsPersistence, SettingsView, SettingsVisit};

use super::{Destination, MineTab, Subpage, Page, Route};
use crate::{MainView, PageContent};

pub(crate) enum SettingsPanel {
    Deferred {
        error: Option<String>,
        sample: Option<ui_core::playback::CdnSample>,
        wallpaper: Option<crate::startup::WallpaperJob>,
    },
    Ready {
        view: Entity<SettingsView>,
        _events: Subscription,
    },
}

impl SettingsPanel {
    pub(crate) fn view(&self) -> Option<&Entity<SettingsView>> {
        match self {
            Self::Ready { view, .. } => Some(view),
            Self::Deferred { .. } => None,
        }
    }

    pub(crate) fn error<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        match self {
            Self::Ready { view, .. } => view.read(cx).error(),
            Self::Deferred { error, .. } => error.as_deref(),
        }
    }
}

impl MainView {
    pub(crate) fn settings_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsView> {
        let (error, sample, wallpaper) = match &mut self.settings_panel {
            SettingsPanel::Ready { view, .. } => return view.clone(),
            SettingsPanel::Deferred { error, sample, wallpaper } => {
                (error.take(), sample.take(), wallpaper.take())
            }
        };
        let main = cx.weak_entity();
        let persistence = SettingsPersistence::new(
            move |next, window, cx| {
                main.update(cx, |view, cx| view.save_settings(next, window, cx))
                    .map_err(|_| "设置窗口已关闭。".to_owned())?
            },
            Self::publish_settings,
        );
        let view = cx.new(|cx| {
            let mut view =
                SettingsView::new(error, wallpaper, self.account_view.clone(), persistence, window, cx);
            if let Some(sample) = sample {
                view.set_cdn_sample(sample);
            }
            view
        });
        let events = cx.subscribe_in(&view, window, Self::handle_settings_event);
        self.settings_panel = SettingsPanel::Ready { view: view.clone(), _events: events };
        view
    }

    pub(crate) fn handle_settings_event(
        &mut self,
        settings: &Entity<SettingsView>,
        event: &SettingsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *event {
            SettingsEvent::PreviewToolbarHeight(height) => {
                self.toolbar_preview = height;
                self.position_window_buttons(window);
                cx.notify();
            }
            SettingsEvent::SelectSection(section) => self.select_settings_section(section, window, cx),
            SettingsEvent::OpenShortcutSearch => {
                self.select_settings_section(SettingsSection::Shortcuts, window, cx);
                settings.update(cx, |view, cx| view.focus_shortcut_search(window, cx));
            }
            SettingsEvent::SetIncognito(mode) => self.set_incognito(mode, window, cx),
            SettingsEvent::ChooseRecommendationSource(source) => {
                self.choose_recommendation_source(source, window, cx);
            }
            SettingsEvent::OpenBlacklist => self.open_page(Page::Mine(MineTab::Blacklist), window, cx),
            SettingsEvent::OpenDetail(detail) => {
                self.open_subpage(Subpage::Settings(detail), window, cx)
            }
            SettingsEvent::Breadcrumb(target) => {
                self.select_settings_section(target.section(), window, cx);
                if let Some(visit) = self.current_settings_visit() {
                    visit.follow_breadcrumb(target, window, cx);
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn open_settings(
        &mut self,
        action: OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            OpenSettings::Page => self.navigate(Destination::Settings, window, cx),
            OpenSettings::Section(section) => {
                if matches!(self.history.current(), Route::List(Page::Settings(_), _)) {
                    self.select_settings_section(section, window, cx);
                } else {
                    self.open_page(Page::Settings(section), window, cx);
                }
            }
        }
    }

    pub(super) fn select_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Route::List(Page::Settings(current), page) = self.history.current() else {
            return;
        };
        let PageContent::Settings(visit) = &page.content else {
            return;
        };
        if *current == section && self.settings_detail().is_some() {
            self.travel(-1, window, cx);
            return;
        }
        if *current == section {
            visit.reset_search(window, cx);
            cx.notify();
            return;
        }
        self.open_page(Page::Settings(section), window, cx);
    }

    pub(crate) fn current_settings_visit(&self) -> Option<&SettingsVisit> {
        match &self.current_page()?.content {
            PageContent::Settings(visit) => Some(visit),
            _ => None,
        }
    }

    pub(crate) fn settings_detail(&self) -> Option<ui_settings::SettingsDetail> {
        match self.history.subpage() {
            Some(Subpage::Settings(detail)) => Some(detail),
            _ => None,
        }
    }

    pub(crate) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.settings_detail().is_some() {
            self.travel(-1, window, cx);
        }
        let Some(visit) = self.current_settings_visit() else {
            return false;
        };
        visit.focus_search(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn close_settings_search(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self
            .current_settings_visit()
            .is_some_and(|visit| visit.close_search(window, cx))
        {
            return false;
        }
        cx.notify();
        true
    }
}
