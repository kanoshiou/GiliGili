use ui_core::network::{Priority, ReadExecutor};
use app_core::{
    RequestError,
    history::SearchHint,
    search::{Search, SearchDefault},
};
use gpui_kit::{
    App, AppContext, Context, Entity, Global, Subscription, Task, Window, base::input::InputState,
};
use http::HeaderValue;

use super::SearchAccount;
use ui_core::accounts::AccountChanges;
use ui_core::{
    incognito::Incognito,
    preferences::changes::{DataRestored, SearchSettingsChanged},
    services::LocalHistory,
};

struct GlobalBrowseHints(Entity<BrowseHints>);

impl Global for GlobalBrowseHints {}

pub(super) enum BrowseHint<T> {
    Loading { snapshot: Option<T>, _request: Task<()> },
    Ready(T),
    Failed(Option<T>),
}

impl<T> BrowseHint<T> {
    pub(super) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    fn into_snapshot(self) -> Option<T> {
        match self {
            Self::Ready(data) => Some(data),
            Self::Loading { snapshot, .. } | Self::Failed(snapshot) => snapshot,
        }
    }
}

pub(super) struct BrowseHints {
    account: SearchAccount,
    pub(super) hot: Option<BrowseHint<Vec<String>>>,
    pub(super) discovery: Option<BrowseHint<Vec<String>>>,
    pub(super) default: Option<BrowseHint<Option<SearchDefault>>>,
    _account_changes: Subscription,
    _incognito_changes: Subscription,
    _restored: Subscription,
    _search_settings: Subscription,
}

impl BrowseHints {
    fn get_or_init(cx: &mut App) -> Entity<Self> {
        if let Some(hints) = cx.try_global::<GlobalBrowseHints>() {
            return hints.0.clone();
        }
        let hints = cx.new(|cx| Self {
            account: SearchAccount::current(cx),
            hot: None,
            discovery: None,
            default: None,
            _account_changes: cx.observe_global::<AccountChanges>(Self::refresh_account),
            _incognito_changes: cx.observe_global::<Incognito>(Self::refresh_account),
            _restored: cx.observe_global::<DataRestored>(Self::refresh),
            _search_settings: cx.observe_global::<SearchSettingsChanged>(|hints, cx| {
                if cx.global::<SearchSettingsChanged>().affects_browse_hints() {
                    hints.refresh(cx);
                }
            }),
        });
        cx.set_global(GlobalBrowseHints(hints.clone()));
        hints
    }

    pub(super) fn entity(cx: &App) -> &Entity<Self> {
        &cx.global::<GlobalBrowseHints>().0
    }

    pub(super) fn input<V: 'static>(
        fallback: &'static str,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> (Entity<InputState>, Subscription) {
        let hints = Self::get_or_init(cx);
        let placeholder = hints
            .read(cx)
            .default_candidate()
            .map_or(fallback, |candidate| candidate.label.as_str())
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let observed_input = input.clone();
        let observer = cx.observe_in(&hints, window, move |_, hints, window, cx| {
            let word = hints
                .read(cx)
                .default_candidate()
                .map_or(fallback, |candidate| candidate.label.as_str());
            if word != observed_input.read(cx).presentation().placeholder().as_str() {
                let placeholder = word.to_owned();
                observed_input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx);
                });
            }
            cx.notify();
        });
        (input, observer)
    }

    pub(super) fn default_candidate(&self) -> Option<&SearchDefault> {
        match self.default.as_ref()? {
            BrowseHint::Ready(candidate)
            | BrowseHint::Loading { snapshot: Some(candidate), .. }
            | BrowseHint::Failed(Some(candidate)) => candidate.as_ref(),
            _ => None,
        }
    }

    fn refresh_account(&mut self, cx: &mut Context<Self>) {
        if self.account != SearchAccount::current(cx) {
            self.refresh(cx);
        }
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let account = SearchAccount::current(cx);
        let mut changed = self.account != account;
        if changed {
            self.account = account;
            self.hot = None;
            self.discovery = None;
            self.default = None;
        }

        changed |= self.sync_hint(
            SearchHint::Default,
            |hints| &mut hints.default,
            |search, cookie| search.search_default(cookie),
            cx,
        );
        changed |= self.sync_hint(
            SearchHint::Hot,
            |hints| &mut hints.hot,
            |search, cookie| search.search_hot(cookie),
            cx,
        );
        changed |= self.sync_hint(
            SearchHint::Discovery,
            |hints| &mut hints.discovery,
            |search, cookie| search.search_discovery(cookie),
            cx,
        );
        if changed {
            cx.notify();
        }
    }

    pub(super) fn reload_default(&mut self, cx: &mut Context<Self>) {
        if self.account != SearchAccount::current(cx)
            || self.default.as_ref().is_none_or(BrowseHint::is_loading)
        {
            return;
        }
        let previous = self.default_candidate().map(|candidate| candidate.label.clone());
        self.load(
            SearchHint::Default,
            |hints| &mut hints.default,
            move |search, cookie| {
                let candidate = search.search_default(cookie)?;
                if candidate
                    .as_ref()
                    .is_some_and(|candidate| previous.as_deref() == Some(candidate.label.as_str()))
                {
                    return search.search_default(cookie);
                }
                Ok(candidate)
            },
            cx,
        );
        cx.notify();
    }

    fn sync_hint<T: Send + Unpin + 'static>(
        &mut self,
        hint: SearchHint,
        slot: fn(&mut Self) -> &mut Option<BrowseHint<T>>,
        read: impl FnOnce(&dyn Search, Option<&HeaderValue>) -> Result<T, RequestError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        let visible = cx
            .global::<LocalHistory>()
            .store()
            .ok()
            .and_then(|store| store.search_hint_visible(hint).ok())
            .unwrap_or(true);
        let state = slot(self);
        if !visible {
            return state.take().is_some();
        }
        if matches!(state, None | Some(BrowseHint::Failed(None))) {
            self.load(hint, slot, read, cx);
            return true;
        }
        false
    }

    fn load<T: Send + Unpin + 'static>(
        &mut self,
        hint: SearchHint,
        slot: fn(&mut Self) -> &mut Option<BrowseHint<T>>,
        read: impl FnOnce(&dyn Search, Option<&HeaderValue>) -> Result<T, RequestError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let api = ui_core::services::application(cx);
        let local = ui_core::services::local_data(cx);
        let anonymous = self.account == SearchAccount::Incognito;
        let previous = slot(self).take().and_then(BrowseHint::into_snapshot);
        let request = cx.spawn(async move |hints, cx| {
            let response = cx
                .background_executor()
                .spawn_read(Priority::Background, async move {
                    api.search_cookie(anonymous)
                        .and_then(|cookie| read(api.search(), cookie.as_ref()))
                        .inspect_err(|error| {
                            let operation = match hint {
                                SearchHint::Hot => "无法加载热门搜索",
                                SearchHint::Discovery => "无法加载搜索发现",
                                SearchHint::Default => "无法加载默认搜索词",
                                SearchHint::Suggestions => unreachable!(),
                            };
                            let kind = error.diagnostic();
                            local.record_error(operation, kind);
                        })
                        .ok()
                })
                .await;
            let _ = hints.update(cx, |hints, cx| {
                let state = slot(hints);
                let snapshot = state.take().and_then(BrowseHint::into_snapshot);
                *state = Some(response.map_or(BrowseHint::Failed(snapshot), BrowseHint::Ready));
                cx.notify();
            });
        });
        *slot(self) = Some(BrowseHint::Loading { snapshot: previous, _request: request });
    }
}
