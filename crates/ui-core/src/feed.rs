use std::{
    collections::{BTreeMap, HashSet},
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::{
    Application, RequestError, VideoCard, VideoDetail,
    accounts::{Buvid, PlaybackAccount, Purpose, Session},
    links::VideoId,
};
use futures_util::{FutureExt, future::Shared};
use gpui_kit::{App, Global, Pixels, Point, Task, Window, WindowId};
use http::HeaderValue;

use crate::network::{Priority, ReadExecutor, ReadTask};
use crate::{incognito::Incognito, services::LocalHistory};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct PlatformBlocks(pub std::sync::Arc<HashSet<NonZeroU64>>);

impl Global for PlatformBlocks {}

impl PlatformBlocks {
    pub fn contains(&self, uid: NonZeroU64) -> bool {
        self.0.contains(&uid)
    }

    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }
}

pub type PreparedDetail = Shared<ReadTask<Option<(PlaybackAccount, VideoDetail)>>>;

#[derive(Default)]
pub struct VideoIntent {
    pending: Option<Task<()>>,
    target: Option<IntentTarget>,
    request: Option<PreparedDetail>,
    slot: Arc<()>,
}

struct IntentTarget {
    window: WindowId,
    id: VideoId,
    identity: BrowseIdentity,
    origin: Point<Pixels>,
    since: Instant,
    card: Option<VideoCard>,
}

impl Global for VideoIntent {}

impl VideoIntent {
    fn matches(&self, id: &VideoId, window: &Window, cx: &App) -> bool {
        self.target.as_ref().is_some_and(|target| {
            target.window == window.window_handle().window_id()
                && target.id == *id
                && target.identity == BrowseIdentity::playback(cx)
                && target.since.elapsed() < Duration::from_secs(15)
        })
    }

    pub fn aim(
        id: &VideoId,
        card: impl FnOnce() -> Option<VideoCard>,
        pressed: bool,
        window: &Window,
        cx: &mut App,
    ) {
        if !pressed
            && (!window.is_window_active()
                || cx.global::<Incognito>().is_enabled()
                || crate::services::CachePolicy::constrained(cx))
        {
            return;
        }
        let origin = window.mouse_position();
        if let Some(intent) = cx.try_global::<Self>()
            && intent.matches(id, window, cx)
            && (intent.request.is_some()
                || (!pressed
                    && intent.pending.is_some()
                    && intent
                        .target
                        .as_ref()
                        .is_some_and(|target| (target.origin - origin).magnitude() <= 6.)))
        {
            return;
        }
        let target = IntentTarget {
            window: window.window_handle().window_id(),
            id: id.clone(),
            identity: BrowseIdentity::playback(cx),
            origin,
            since: Instant::now(),
            card: card(),
        };
        let intent = cx.default_global::<Self>();
        intent.target = Some(target);
        intent.request = None;
        intent.pending = None;
        if cx.global::<Incognito>().is_enabled() || !window.is_window_active() {
            return;
        }
        if pressed {
            Self::prepare(Priority::Playback, cx);
        } else {
            let handle = window.window_handle();
            let task = cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let _ = handle.update(cx, |_, window, cx| {
                    if window.is_window_active()
                        && window.is_window_hovered()
                        && (window.mouse_position() - origin).magnitude() <= 6.
                    {
                        Self::prepare(Priority::Background, cx);
                    }
                });
            });
            cx.global_mut::<Self>().pending = Some(task);
        }
    }

    fn prepare(priority: Priority, cx: &mut App) {
        let api = crate::services::application(cx);
        let intent = cx.global::<Self>();
        let Some(target) = &intent.target else { return };
        if Arc::strong_count(&intent.slot) != 1
            || target.identity != BrowseIdentity::playback(cx)
            || cx.global::<Incognito>().is_enabled()
        {
            return;
        }
        let slot = intent.slot.clone();
        let id = target.id.clone();
        let task = cx.background_executor().spawn_read(priority, async move {
            let _slot = slot;
            let account = api.playback_account().ok()?;
            let detail = api
                .catalog()
                .detail_for_playback(&id, account.cookie.as_ref(), account.authenticated)
                .ok()?;
            Some((account, detail))
        });
        cx.global_mut::<Self>().request = Some(task.shared());
    }

    pub fn cancel_pending(cx: &mut App) {
        if cx.has_global::<Self>() {
            cx.global_mut::<Self>().pending = None;
        }
    }

    pub fn detail(id: &VideoId, window: &Window, cx: &App) -> Option<PreparedDetail> {
        let intent = cx.try_global::<Self>()?;
        intent.matches(id, window, cx).then(|| intent.request.clone()).flatten()
    }

    pub fn card(id: &VideoId, window: &Window, cx: &App) -> Option<VideoCard> {
        let intent = cx.try_global::<Self>()?;
        intent
            .matches(id, window, cx)
            .then(|| intent.target.as_ref()?.card.clone())
            .flatten()
    }

    pub fn clear(cx: &mut App) {
        if cx.has_global::<Self>() {
            let intent = cx.global_mut::<Self>();
            intent.target = None;
            intent.pending = None;
            intent.request = None;
        }
    }
}

pub struct PlatformBlocksChanged;

impl Global for PlatformBlocksChanged {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowseIdentity {
    #[default]
    Anonymous,
    Selected {
        purpose: Purpose,
        revision: u64,
    },
}

impl BrowseIdentity {
    pub fn recommendations(cx: &App) -> Self {
        Self::current(cx, Purpose::Recommendations)
    }

    pub fn playback(cx: &App) -> Self {
        Self::current(cx, Purpose::Playback)
    }

    fn current(cx: &App, purpose: Purpose) -> Self {
        Self::for_purpose(
            purpose,
            crate::accounts::AccountChanges::revision(cx, purpose),
            *cx.global::<Incognito>(),
        )
    }

    fn for_purpose(purpose: Purpose, revision: u64, mode: Incognito) -> Self {
        if mode.is_enabled() {
            Self::Anonymous
        } else {
            Self::Selected { purpose, revision }
        }
    }

    pub fn reader(self, api: &Application) -> Result<Reader, RequestError> {
        self.resolve(|purpose| Reader::selected(api, purpose))
    }

    fn resolve(
        self,
        selected: impl FnOnce(Purpose) -> Result<Reader, RequestError>,
    ) -> Result<Reader, RequestError> {
        match self {
            Self::Anonymous => Ok(Reader { session: None, buvid: None }),
            Self::Selected { purpose, .. } => selected(purpose),
        }
    }

    pub fn cookie(self, api: &Application) -> Result<Option<HeaderValue>, RequestError> {
        Ok(self.reader(api)?.cookie())
    }

    pub fn playback_account(
        self,
        api: &Application,
    ) -> Result<app_core::accounts::PlaybackAccount, RequestError> {
        let reader = self.reader(api)?;
        Ok(app_core::accounts::PlaybackAccount::from_session(
            reader.session,
            reader.buvid,
        ))
    }

    pub fn detail(
        self,
        api: &Application,
        id: &app_core::links::VideoId,
    ) -> Result<app_core::VideoDetail, RequestError> {
        let account = self.playback_account(api)?;
        api.catalog()
            .detail_for_playback(id, account.cookie.as_ref(), account.authenticated)
    }
}

#[derive(Clone)]
pub struct Reader {
    pub session: Option<Session>,
    pub buvid: Option<Buvid>,
}

impl Reader {
    pub fn selected(api: &Application, purpose: Purpose) -> Result<Self, RequestError> {
        let (session, buvid) = api
            .read_account(purpose, app_core::accounts::AccountScope::IncludeGuest)
            .and_then(|account| account.require_saved("所选账号已退出，请重试。"))
            .map_err(|reason| RequestError::Retryable(format!("无法读取账号。{reason}")))?;
        Ok(Self { session, buvid })
    }

    pub fn uid(&self) -> Option<NonZeroU64> {
        self.session.as_ref().map(|session| session.account().mid)
    }

    pub fn cookie(&self) -> Option<HeaderValue> {
        app_core::accounts::account_cookie(self.session.as_ref(), self.buvid.as_ref())
    }

    pub fn write_credentials(&self) -> Result<(HeaderValue, &str), RequestError> {
        let session = self.session.as_ref().ok_or_else(login_required)?;
        let csrf = session.csrf().ok_or_else(|| {
            RequestError::Unavailable("请重新登录或导入包含 bili_jct 的 Cookie。".into())
        })?;
        Ok((session.cookie_header(self.buvid.as_ref()), csrf))
    }

    pub fn access_key(&self) -> Result<&str, RequestError> {
        self.session
            .as_ref()
            .ok_or_else(login_required)?
            .access_key()
            .ok_or_else(|| {
                RequestError::Unavailable("请在账号窗口用哔哩哔哩 App 扫码登录，以使用推荐反馈。".into())
            })
    }

    pub fn blocked_creators(&self, api: &Application) -> Result<HashSet<NonZeroU64>, RequestError> {
        match &self.session {
            Some(session) => api
                .feed_actions()
                .blocked_creators(&session.cookie_header(self.buvid.as_ref())),
            None => Ok(HashSet::new()),
        }
    }
}

fn login_required() -> RequestError {
    RequestError::Unavailable("请先登录并选择对应账号用途。".into())
}

pub fn platform_blocks(api: &Application) -> Result<HashSet<NonZeroU64>, RequestError> {
    Reader::selected(api, Purpose::Main)?.blocked_creators(api)
}

pub fn local_blocks(cx: &App) -> Result<BTreeMap<NonZeroU64, String>, RequestError> {
    let blocked = cx
        .global::<LocalHistory>()
        .store()
        .and_then(|store| store.blocked_authors().map_err(|error| error.to_string()))
        .map_err(RequestError::Retryable)?;
    Ok(blocked.into_iter().map(|entry| (entry.uid, entry.label())).collect())
}

#[cfg(test)]
mod tests {
    use app_core::accounts::{Account, Cookies, LoginMethod};
    use super::*;

    #[test]
    fn incognito_never_opens_the_account_store() {
        for mode in [Incognito::Temporary, Incognito::Persistent] {
            for purpose in [Purpose::Recommendations, Purpose::Playback] {
                let identity = BrowseIdentity::for_purpose(purpose, 1, mode);
                let reader = identity.resolve(|_| unreachable!()).unwrap();
                assert!(reader.session.is_none() && reader.cookie().is_none() && reader.buvid.is_none());
            }
        }
    }

    #[test]
    fn readers_follow_the_selected_purpose_and_keep_guest_access_separate() {
        for purpose in [Purpose::Recommendations, Purpose::Playback] {
            let identity = BrowseIdentity::for_purpose(purpose, 1, Incognito::Off);
            assert_ne!(identity, BrowseIdentity::for_purpose(purpose, 2, Incognito::Off));
            let reader = identity
                .resolve(|selected| {
                    assert_eq!(selected, purpose);
                    let account = Account {
                        mid: NonZeroU64::MIN,
                        name: String::new(),
                        method: LoginMethod::Cookie,
                    };
                    let cookies = Cookies::parse("SESSDATA=example").unwrap();
                    Ok(Reader {
                        session: Some(Session::new(account, cookies, None)),
                        buvid: None,
                    })
                })
                .unwrap();
            assert_eq!(reader.uid(), Some(NonZeroU64::MIN));
            assert!(reader.cookie().unwrap().is_sensitive());
            let guest = identity
                .resolve(|_| Ok(Reader { session: None, buvid: Buvid::parse("guest") }))
                .unwrap();
            assert_eq!(guest.uid(), None);
            assert_eq!(guest.cookie().unwrap(), "buvid3=guest");
            assert!(identity.resolve(|_| Err(RequestError::SignIn(String::new()))).is_err());
        }
    }
}
