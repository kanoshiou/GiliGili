use gpui_kit::{Context, Window, component::WindowExt};

use ui_core::incognito::Incognito;

use crate::{MainView, navigation::Route};

impl MainView {
    pub(crate) fn set_incognito(
        &mut self,
        mode: Incognito,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = *cx.global::<Incognito>();
        let persistent = mode == Incognito::Persistent;
        if persistent != self.settings.persistent_incognito {
            self.edit_settings(window, cx, |settings| settings.persistent_incognito = persistent);
            if let Some(error) = self.settings_panel.error(cx) {
                window.push_notification(error.to_owned(), cx);
                return;
            }
        }
        if mode == previous {
            return;
        }
        crate::application(cx).catalog().set_persist_enabled(!mode.is_enabled());
        crate::application(cx)
            .snapshots()
            .set_persist_enabled(!mode.is_enabled());
        cx.set_global(mode);
        crate::watch_sync::reconcile(cx);
        if mode.is_enabled() != previous.is_enabled() {
            ui_core::playback::SuspendedPlayback::release_for_account_change(cx);
            crate::navigation::PageSnapshotCache::clear(cx);
            self.invalidate_quiet_playback(window, cx);
            if let Some(Route::Detail { view, .. }) = self.playback_route() {
                view.update(cx, |detail, cx| detail.incognito_changed(cx));
            }
            for (_, page) in self.history.pages() {
                if let crate::PageContent::Search { view, .. } = &page.content {
                    view.update(cx, |search, cx| search.incognito_changed(cx));
                }
            }
        }
        cx.notify();
    }
}
