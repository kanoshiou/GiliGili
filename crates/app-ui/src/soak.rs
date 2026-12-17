use std::{
    io,
    num::NonZeroU64,
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use app_core::{Application, NetworkPrefs, backup::LocalData, dynamics::Person};
use gpui_kit::{App, AsyncWindowContext, Context, Result, WeakEntity, Window, point, px};
use media_core::{
    playback::{Backend, Options, Player, SubtitleFile, Updates},
    source::Source,
};

use crate::{
    CommentSource, Destination, DynamicsScreen, MainView, Page, PageContent, Route, Settings,
    SuspendedPlayback, VideoId, VideoLink, VideoOpen, application, navigation::PageSnapshotCache, ui,
};

pub const VIDEOS: usize = 100;
pub const COVERS: usize = 10_000;
pub const PAGES: usize = 1_000;
pub const RETURN_SECS: usize = 32;
pub const IDLE_SECS: usize = 130;

pub struct Sample {
    pub phase: &'static str,
    pub completed: usize,
    pub decoded_bytes: u64,
    pub cache_bytes: u64,
    pub snapshots: usize,
    pub snapshot_bytes: usize,
    pub alive_views: usize,
    pub subscription_groups: usize,
    pub suspended: bool,
}

struct Session<F> {
    main: WeakEntity<MainView>,
    views: Vec<gpui::AnyWeakEntity>,
    subscriptions: Vec<Weak<[gpui::Subscription]>>,
    report: F,
}

impl<F: Fn(Sample)> Session<F> {
    fn sample(
        &mut self,
        phase: &'static str,
        completed: usize,
        cx: &mut AsyncWindowContext,
    ) -> Result<()> {
        self.views.retain(|view| view.is_upgradable());
        self.subscriptions.retain(|group| group.strong_count() > 0);
        cx.update(|_, cx| {
            let (snapshots, snapshot_bytes) = PageSnapshotCache::usage(cx);
            (self.report)(Sample {
                phase,
                completed,
                decoded_bytes: ui::decoded_image_cache_bytes(cx),
                cache_bytes: application(cx).catalog().cache_stats().memory_bytes,
                snapshots,
                snapshot_bytes,
                alive_views: self.views.len(),
                subscription_groups: self.subscriptions.len(),
                suspended: SuspendedPlayback::has_entry(cx),
            });
        })
    }

    async fn open(
        &mut self,
        cx: &mut AsyncWindowContext,
        navigate: impl FnOnce(&mut MainView, &mut Window, &mut Context<MainView>),
        ready: impl Fn(&Route, &App) -> bool,
    ) -> Result<()> {
        self.main.update_in(cx, |main, window, cx| {
            let before = main.history.current_visit_id();
            navigate(main, window, cx);
            if before == main.history.current_visit_id() {
                return Err(io::Error::other("页面没有切换"));
            }
            let entity = match main.history.current() {
                Route::Detail { view, _subscriptions } => {
                    let weak = Rc::downgrade(_subscriptions);
                    self.subscriptions.push(weak);
                    view.clone().into_any()
                }
                Route::Comments { view, .. } => view.clone().into_any(),
                Route::Dynamics { view, _subscriptions } => {
                    let weak = Rc::downgrade(_subscriptions);
                    self.subscriptions.push(weak);
                    view.clone().into_any()
                }
                Route::List(_, state) => match &state.content {
                    PageContent::Search { view, .. } => view.clone().into_any(),
                    _ => return Ok(()),
                },
                _ => return Ok(()),
            };
            self.views.push(entity.downgrade());
            Ok(())
        })??;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !self
            .main
            .update_in(cx, |main, _, cx| ready(main.history.current(), cx))?
        {
            if Instant::now() >= deadline {
                return Err(io::Error::other("页面内容或视频首帧未就绪").into());
            }
            cx.background_executor().timer(Duration::from_millis(20)).await;
        }
        drawn(cx).await
    }

    async fn home(&mut self, cx: &mut AsyncWindowContext) -> Result<()> {
        self.open(
            cx,
            |main, window, cx| main.navigate(Destination::Home, window, cx),
            |route, _| matches!(route, Route::List(Page::Home(_), _)),
        )
        .await
    }

    async fn run(&mut self, cx: &mut AsyncWindowContext) -> Result<()> {
        cx.update(|_, cx| ui::take_painted_covers(cx))?;
        drawn(cx).await?;
        cx.background_executor().timer(Duration::from_secs(2)).await;
        if cx.update(|_, cx| ui::take_painted_covers(cx).is_empty())? {
            return Err(io::Error::other("首页封面未绘制").into());
        }
        self.sample("home", 0, cx)?;
        drawn(cx).await?;
        self.videos(cx).await?;
        self.covers(cx).await?;
        self.pages(cx).await?;
        for seconds in 1..=IDLE_SECS {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            self.sample("idle", seconds, cx)?;
        }
        Ok(())
    }

    async fn videos(&mut self, cx: &mut AsyncWindowContext) -> Result<()> {
        self.sample("videos", 0, cx)?;
        for n in 1..=VIDEOS {
            let id = NonZeroU64::try_from(n as u64)?;
            self.open(
                cx,
                |main, window, cx| {
                    let link = VideoLink { id: VideoId::Av(id), part: None, start: None };
                    main.open_detail(link, VideoOpen { play_now: true, ..Default::default() }, window, cx);
                },
                |route, cx| matches!(route, Route::Detail { view, .. } if view.read(cx).playing_sample(id, cx)),
            ).await?;
            self.sample("videos", n, cx)?;
        }
        self.home(cx).await?;
        self.sample("after_videos", 0, cx)?;
        for seconds in 1..=RETURN_SECS {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            self.sample("after_videos", seconds, cx)?;
        }
        Ok(())
    }

    async fn covers(&mut self, cx: &mut AsyncWindowContext) -> Result<()> {
        self.sample("covers", 0, cx)?;
        let mut seen = vec![false; COVERS];
        let mut count = 0;
        let mut progress = Instant::now();
        let mut last = 0;
        while count < COVERS {
            let painted = cx.update(|_, cx| ui::take_painted_covers(cx))?;
            let before = count;
            for url in painted {
                let Some((_, name)) = url.rsplit_once('/') else {
                    continue;
                };
                let Some(id) = name.strip_suffix(".jpg").and_then(|id| id.parse::<usize>().ok()) else {
                    continue;
                };
                if let Some(shown) = id.checked_sub(1).and_then(|index| seen.get_mut(index))
                    && !std::mem::replace(shown, true)
                {
                    count += 1;
                }
            }
            if count == before {
                if progress.elapsed() > Duration::from_secs(10) {
                    return Err(io::Error::other(format!("封面绘制停滞，已显示 {count} 张")).into());
                }
                cx.background_executor().timer(Duration::from_millis(20)).await;
                continue;
            }
            progress = Instant::now();
            if count >= last + 250 || count == COVERS {
                self.sample("covers", count, cx)?;
                last = count;
                if count == COVERS {
                    break;
                }
            }
            self.main.update_in(cx, |main, _, cx| {
                if let Route::List(Page::Home(_), page) = main.history.current() {
                    let scroll = &page.scroll;
                    let delta = scroll.bounds().size.height * 0.7;
                    scroll.set_offset(point(px(0.), scroll.offset().y - delta));
                    cx.notify();
                }
            })?;
            drawn(cx).await?;
        }
        Ok(())
    }

    async fn pages(&mut self, cx: &mut AsyncWindowContext) -> Result<()> {
        self.sample("pages", 0, cx)?;
        for n in 1..=PAGES {
            let id = NonZeroU64::try_from(n as u64)?;
            match n % 5 {
                1 => {
                    let user = Person { id, name: format!("作者 {n}"), avatar: None };
                    self.open(
                        cx,
                        |main, window, cx| main.open_dynamics(DynamicsScreen::User(user), window, cx),
                        |route, cx| matches!(route, Route::Dynamics { view, .. } if view.read(cx).loaded_posts() > 0),
                    ).await?;
                }
                2 => {
                    let url = url::Url::parse(&format!("https://www.bilibili.com/read/cv{id}"))?;
                    self.open(
                        cx,
                        |main, window, cx| main.open_comments(CommentSource::Article(id), url, window, cx),
                        |route, cx| matches!(route, Route::Comments { view, .. } if view.read(cx).total_count().is_some_and(|count| count > 0)),
                    ).await?;
                }
                3 => {
                    self.open(
                        cx,
                        |main, window, cx| main.navigate(Destination::Search, window, cx),
                        |route, _| route.list_page() == Some(Page::Section(Destination::Search)),
                    )
                    .await?
                }
                4 => {
                    self.open(
                        cx,
                        |main, window, cx| main.navigate(Destination::Settings, window, cx),
                        |route, _| matches!(route.list_page(), Some(Page::Settings(_))),
                    )
                    .await?
                }
                _ => self.home(cx).await?,
            }
            if n % 25 == 0 {
                self.sample("pages", n, cx)?;
            }
        }
        Ok(())
    }
}

async fn drawn(cx: &mut AsyncWindowContext) -> Result<()> {
    let (tx, rx) = async_channel::bounded(1);
    cx.update(|window, _| {
        ui::after_next_draw(window, move |_, _| {
            let _ = tx.try_send(());
        })
    })?;
    rx.recv().await?;
    Ok(())
}

enum MediaInput {
    Files(PathBuf),
    Http(String),
}

struct Clips<B>(B, MediaInput);

impl<B> Clips<B> {
    fn local(&self, media: Source) -> io::Result<Source> {
        let Source::Online(mut media) = media else {
            return Err(io::Error::other("未收到测试视频流"));
        };
        let cid = media
            .candidates
            .first()
            .and_then(|item| item.url.strip_prefix("https://media.invalid/"))
            .and_then(|path| path.strip_suffix(".mp4"))
            .and_then(|id| id.parse::<NonZeroU64>().ok())
            .ok_or_else(|| io::Error::other("测试媒体地址无效"))?;
        match &self.1 {
            MediaInput::Files(dir) => Ok(Source::File(dir.join(format!("{cid}.mp4")))),
            MediaInput::Http(url) => {
                media.candidates[0].url.clone_from(url);
                Ok(Source::Online(media))
            }
        }
    }
}

impl<B: Backend> Backend for Clips<B> {
    fn warm_up(&self) -> io::Result<()> {
        self.0.warm_up()
    }

    fn start(
        &self,
        media: Source,
        title: String,
        options: Options,
        agent: &'static str,
    ) -> io::Result<(Box<dyn Player>, Updates)> {
        self.0.start(self.local(media)?, title, options, agent)
    }

    fn start_preview(
        &self,
        media: Source,
        title: String,
        options: Options,
        agent: &'static str,
    ) -> io::Result<(Box<dyn Player>, Updates)> {
        self.0.start_preview(self.local(media)?, title, options, agent)
    }

    fn prepare_vtt(&self, text: &str) -> io::Result<SubtitleFile> {
        self.0.prepare_vtt(text)
    }

    fn wait_for_stopped_players(&self) {
        self.0.wait_for_stopped_players();
    }
}

pub fn run(
    local: impl LocalData<Settings> + 'static,
    backend: impl Backend + 'static,
    clips: PathBuf,
    connect: impl FnOnce(&NetworkPrefs) -> std::result::Result<Application, String> + Send + 'static,
    report: impl Fn(Sample) + 'static,
) {
    let backend = Clips(backend, MediaInput::Files(clips));
    let backend = move |_: &app_core::NetworkPrefs| backend;
    crate::run_with(local, backend, connect, false, move |window, cx| {
        cx.spawn_in(window, async move |main, cx| {
            let mut session = Session {
                main,
                views: Vec::new(),
                subscriptions: Vec::new(),
                report,
            };
            if let Err(error) = session.run(cx).await {
                eprintln!("内存测试中止，{error:#}");
                std::process::exit(1);
            }
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
    });
}

pub fn run_perf(
    local: impl LocalData<Settings> + 'static,
    backend: impl Backend + 'static,
    connect: impl FnOnce(&NetworkPrefs) -> std::result::Result<Application, String> + Send + 'static,
    url: Option<String>,
) {
    let play = url.is_some();
    let backend = Clips(backend, MediaInput::Http(url.unwrap_or_default()));
    let backend = move |_: &app_core::NetworkPrefs| backend;
    crate::run_with(local, backend, connect, false, move |window, cx| {
        cx.spawn_in(window, async move |main, cx| {
            if let Err(error) = measure(main, play, cx).await {
                eprintln!("本地性能采样中止，{error:#}");
                std::process::exit(1);
            }
        })
        .detach();
    });
}

async fn measure(main: WeakEntity<MainView>, play: bool, cx: &mut AsyncWindowContext) -> Result<()> {
    use std::cell::Cell;
    use media_core::playback::Phase;
    cx.update(|_, cx| ui::take_painted_covers(cx))?;
    drawn(cx).await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.update(|_, cx| ui::take_painted_covers(cx).is_empty())? {
        if Instant::now() >= deadline {
            return Err(io::Error::other("首页封面未绘制").into());
        }
        cx.background_executor().timer(Duration::from_millis(50)).await;
    }
    println!("home");
    if !play {
        return Ok(());
    }
    cx.background_executor().timer(Duration::from_secs(1)).await;
    let painted = Rc::new(Cell::new(None));
    let start = Instant::now();
    main.update_in(cx, |main, window, cx| {
        let link = VideoLink {
            id: VideoId::Av(NonZeroU64::MIN),
            part: None,
            start: None,
        };
        main.open_detail(link, VideoOpen { play_now: true, ..Default::default() }, window, cx);
        if let Route::Detail { view, .. } = main.history.current() {
            let painted = painted.clone();
            view.update(cx, |detail, _| {
                detail.on_detail_paint = Some(Box::new(move || painted.set(Some(start.elapsed()))));
            });
        }
    })?;
    let mut delays = vec![start.elapsed().as_micros()];
    while start.elapsed() < Duration::from_secs(1) {
        let interval = Duration::from_millis(8);
        let due = Instant::now() + interval;
        cx.background_executor().timer(interval).await;
        delays.push(Instant::now().saturating_duration_since(due).as_micros());
    }
    while painted.get().is_none() && start.elapsed() < Duration::from_secs(10) {
        cx.background_executor().timer(Duration::from_millis(20)).await;
    }
    let paint = painted.get().ok_or_else(|| io::Error::other("详情页未绘制"))?;
    println!("opening {} {delays:?}", paint.as_micros());
    loop {
        main.update_in(cx, |main, window, cx| {
            if window.is_visible()
                && let Route::Detail { view, .. } = main.history.current()
                && let Some(status) = view.read(cx).sample_status()
                && status.phase == Phase::Playing
                && let Some(video) = status.info.as_ref().and_then(|info| info.video.as_ref())
                && let Some([width, height]) = video.resolution
                && let Some(codec) = &video.codec
            {
                println!(
                    "playing {} {width}x{height} {codec} {:?}",
                    status.position, video.hardware_decoder
                );
            }
        })?;
        cx.background_executor().timer(Duration::from_millis(500)).await;
    }
}

pub fn run_danmaku(
    local: impl LocalData<Settings> + 'static,
    backend: impl Backend + 'static,
    connect: impl FnOnce(&NetworkPrefs) -> std::result::Result<Application, String> + Send + 'static,
    link: VideoLink,
    interval: std::ops::Range<f64>,
) {
    let backend = move |_: &app_core::NetworkPrefs| backend;
    crate::run_with(local, backend, connect, false, move |window, cx| {
        cx.spawn_in(window, async move |main, cx| {
            if drawn(cx).await.is_err() {
                return;
            }
            let _ = main.update_in(cx, |main, window, cx| {
                main.open_detail(link, VideoOpen { play_now: true, ..Default::default() }, window, cx);
            });
            loop {
                let observed = main.update_in(cx, |main, window, cx| {
                    if window.is_visible()
                        && let Route::Detail { view, .. } = main.history.current()
                        && let Some(status) = view.read(cx).sample_status()
                        && status.phase == media_core::playback::Phase::Playing
                        && let Some(video) = status.info.as_ref().and_then(|info| info.video.as_ref())
                    {
                        let (enabled, cues, fps, interval_cues) = view.read(cx).sample_danmaku(&interval, cx);
                        let size = window.viewport_size();
                        println!("danmaku {}", serde_json::json!({
                            "position": status.position, "resolution": video.resolution,
                            "codec": video.codec, "enabled": enabled, "cues": cues, "fps": fps, "interval_cues": interval_cues,
                            "window": [f32::from(size.width), f32::from(size.height)]
                        }));
                    }
                });
                if observed.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
        })
        .detach();
    });
}
