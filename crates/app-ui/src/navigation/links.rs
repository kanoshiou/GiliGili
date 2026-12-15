use ui_core::network::{Priority, ReadExecutor};
use std::{num::NonZeroU64, rc::Rc, time::Duration};

use app_core::{
    dynamics::{DetailTarget, Topic},
    favorites::SubscriptionId,
    links::{CommentAnchor, LinkTarget, PageLink, SpaceLink, SpaceSection},
    pgc::SeasonLink,
    space::content::{CollectionId, ContentKind, SpaceTab},
};
use gpui_kit::{Context, Window};
use ui_core::content_links::{LinkPlayback, NativePageLink, PlaybackLink, SeasonOpen};

use crate::{
    VideoOpen, MainView, application, browser, dynamics_view::Screen as DynamicsScreen, favorites_view,
    space_view::SpaceSubpage,
};

use super::{Destination, Library, MineTab, Page, Route, Subpage};

impl MainView {
    pub(crate) fn open_content_url(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = LinkTarget::parse(address) {
            self.open_link_target(&target, window, cx);
        } else {
            self.cancel_pending_link(cx);
            browser::open(address, cx);
        }
    }

    pub(crate) fn open_link_target(
        &mut self,
        target: &LinkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_link_target_with_playback(target, LinkPlayback::default(), window, cx);
    }

    pub(crate) fn open_link_target_with_playback(
        &mut self,
        target: &LinkTarget,
        playback: LinkPlayback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_link(cx);
        if let LinkTarget::Short(url) = target {
            self.open_short_link(url.clone(), playback, window, cx);
        } else if !self.open_resolved_link_target(target, playback, window, cx)
            && let LinkTarget::Page(url) = target
        {
            browser::open(url.as_str(), cx);
        }
    }

    fn open_short_link(
        &mut self,
        original: url::Url,
        playback: LinkPlayback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let api = application(cx);
        let short = original.clone();
        self.link_status = Some("正在解析短链接…".into());
        self.link_request = Some(cx.spawn_in(window, async move |view, cx| {
            let target = cx
                .background_executor()
                .spawn_read(Priority::Interactive, async move { api.links().resolve_short_link(&short) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.link_request.take();
                view.link_status = None;
                if !target
                    .is_ok_and(|target| view.open_resolved_link_target(&target, playback, window, cx))
                {
                    browser::open(original.as_str(), cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn cancel_pending_link(&mut self, cx: &mut Context<Self>) {
        self.link_request.take();
        if self.link_status.take().is_some() {
            cx.notify();
        }
    }

    fn open_resolved_link_target(
        &mut self,
        target: &LinkTarget,
        playback: LinkPlayback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match target {
            LinkTarget::Video(link) => {
                let mut link = link.clone();
                link.start = playback.history_start.or(link.start);
                self.open_detail(
                    link,
                    VideoOpen {
                        play_now: playback.play_now || playback.history_start.is_some(),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            }
            LinkTarget::VideoComment(link, anchor) => {
                self.open_detail(
                    link.clone(),
                    VideoOpen {
                        anchor: Some(*anchor),
                        play_now: playback.play_now,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            }
            LinkTarget::Page(url) => {
                let Some(page) = NativePageLink::from_url(url) else {
                    return false;
                };
                match page {
                    NativePageLink::Playback(link) => {
                        self.open_playback_link(link, playback.history_start, window, cx)
                    }
                    NativePageLink::FavoriteFolder(id) => self.open_favorite_folder(id, window, cx),
                    NativePageLink::Page(link) => self.open_page_link(link, window, cx),
                    NativePageLink::Space(link) => self.open_space(link, window, cx),
                    NativePageLink::Article(source) => {
                        self.open_article(source, CommentAnchor::parse(url), window, cx)
                    }
                    NativePageLink::Album(id) => {
                        self.open_dynamics(DynamicsScreen::Post(DetailTarget::Album(id)), window, cx)
                    }
                    NativePageLink::Comments(source) => {
                        self.open_comments(source, url.clone(), window, cx)
                    }
                }
            }
            LinkTarget::Short(_) => return false,
        }
        true
    }

    fn open_page_link(&mut self, link: PageLink, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            PageLink::Topic(id) => {
                self.open_dynamics(DynamicsScreen::Topic(Topic { id, name: String::new() }), window, cx)
            }
            PageLink::SpaceCollection { uid, id } => self.open_space_collection(uid, id, window, cx),
            PageLink::WatchLater => {
                self.open_page(Page::Mine(MineTab::Library(Library::WatchLater)), window, cx)
            }
            PageLink::History => {
                self.open_page(Page::Mine(MineTab::Library(Library::History)), window, cx)
            }
            PageLink::Search(keyword) => {
                self.navigate(Destination::Search, window, cx);
                if let Some(search) = self.current_search() {
                    search.update(cx, |search, cx| search.search_text(&keyword, window, cx));
                }
            }
        }
    }

    fn open_space_collection(
        &mut self,
        uid: NonZeroU64,
        id: CollectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use favorites_view::DetailOrigin;

        let (id, title, origin) = match id {
            CollectionId::Season(id) => {
                (SubscriptionId::Season(id), "视频合集", DetailOrigin::Member(uid))
            }
            CollectionId::SubscribedSeason(id) => {
                (SubscriptionId::Season(id), "视频合集", DetailOrigin::Subscription)
            }
            CollectionId::Favorite(id) => return self.open_favorite_folder(id, window, cx),
            CollectionId::Series(_) | CollectionId::Article(_) => {
                let (section, kind, title) = match id {
                    CollectionId::Series(_) => {
                        (SpaceSection::Collections, ContentKind::Collections, "视频系列")
                    }
                    _ => (SpaceSection::Articles, ContentKind::ArticleCollections, "专栏文集"),
                };
                self.open_space_at(
                    SpaceLink { uid, section },
                    Some(SpaceSubpage::Collection {
                        tab: SpaceTab::Uploads,
                        kind,
                        id,
                        title: title.into(),
                    }),
                    window,
                    cx,
                );
                return;
            }
        };
        self.open_favorites(
            favorites_view::Location::Detail { id, title: title.into(), origin },
            window,
            cx,
        );
    }

    fn open_favorite_folder(&mut self, id: NonZeroU64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_favorites(
            favorites_view::Location::Detail {
                id: SubscriptionId::Folder(id),
                title: "收藏夹".into(),
                origin: favorites_view::DetailOrigin::Folder,
            },
            window,
            cx,
        );
    }

    pub(crate) fn open_space(&mut self, link: SpaceLink, window: &mut Window, cx: &mut Context<Self>) {
        self.open_space_at(link, None, window, cx);
    }

    fn open_space_at(
        &mut self,
        link: SpaceLink,
        subpage: Option<SpaceSubpage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subpage = subpage.map(Subpage::Space);
        if matches!(self.history.current(), Route::Space { view, .. } if view.read(cx).link() == link) {
            if let Some(subpage) = subpage {
                self.open_subpage(subpage, window, cx);
                return;
            }
            if !matches!(self.history.subpage(), Some(Subpage::Space(SpaceSubpage::Collection { .. }))) {
                return;
            }
        }
        self.leave_current(window, cx);
        let (view, events) = Self::space_view(link, None, window, cx);
        self.history
            .push_at(Route::Space { view, _events: Rc::new(events) }, subpage);
        self.show_current(window, cx);
    }

    pub(crate) fn open_playback_link(
        &mut self,
        link: PlaybackLink,
        start: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (source, offset) = match link {
            PlaybackLink::Live(room) => {
                self.cancel_pending_link(cx);
                self.open_live(room, window, cx);
                return;
            }
            PlaybackLink::Season(source, offset) => (source, offset),
        };
        self.load_season(source, start.or(offset), SeasonOpen::Default, window, cx);
    }

    pub(crate) fn load_season(
        &mut self,
        source: SeasonLink,
        start: Option<Duration>,
        open: SeasonOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_link(cx);
        let name = if source.is_course() { "课堂" } else { "作品" };
        self.link_status = Some(format!("正在打开{name}…"));
        let api = crate::application(cx);
        self.link_request = Some(cx.spawn_in(window, async move |view, cx| {
            let season = cx
                .background_executor()
                .spawn_read(Priority::Playback, async move {
                    let account = api.playback_account()?;
                    let mut season = api.seasons().season(source, account.cookie.as_ref())?;
                    let start = match open {
                        SeasonOpen::Resume(resume) => resume.select(&mut season, account.uid),
                        _ => start,
                    };
                    Ok::<_, app_core::RequestError>((season, start))
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.link_request.take();
                match season {
                    Ok((season, start)) => view.open_season(season, start, open, window, cx),
                    Err(error) => {
                        view.link_status = Some(format!("无法打开{name}。{error}"));
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }
}
