use gpui_kit::{Context, Entity, Window};
use ui_core::{actions::OpenSettings, navigation::SettingsSection};
use ui_settings::{SettingsEvent, SettingsView, SettingsVisit};

use super::{Destination, MineTab, Subpage, Page, Route};
use crate::{MainView, PageContent};

impl MainView {
    pub(crate) fn handle_settings_event(
        &mut self,
        _: &Entity<SettingsView>,
        event: &SettingsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *event {
            SettingsEvent::SelectSection(section) => self.select_settings_section(section, window, cx),
            SettingsEvent::OpenShortcutSearch => {
                self.select_settings_section(SettingsSection::Shortcuts, window, cx);
                self.settings_view
                    .update(cx, |view, cx| view.focus_shortcut_search(window, cx));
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
