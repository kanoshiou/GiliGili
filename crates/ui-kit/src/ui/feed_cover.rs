use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
    num::NonZeroU16,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use super::{
    cover_size,
    image_cache::ImageCache,
    raster::{self, Fit},
};
use app_core::{
    CoverSize,
    network::{Priority, ReadScope},
};
use gpui_kit::{
    App, Div, EntityId, Global, ObjectFit, Pixels, RenderImage, RenderOnce, Size, Task, Window,
    WindowId, canvas, component::ActiveTheme, div, prelude::*,
};
use super::image_policy::{Visibility, MAX_LOADS, MAX_LOADS_WHILE_WARMING};

const RETAINED_HOME_COVERS: usize = 16;
const MAX_FAILURES: usize = 64;
const RETRY_DELAY: Duration = Duration::from_secs(30);

const RETURN_SIZE: CoverSize = CoverSize {
    width: NonZeroU16::new(192).unwrap(),
    height: NonZeroU16::new(108).unwrap(),
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum CoverResolution {
    Return,
    Display(CoverSize),
}

impl CoverResolution {
    fn for_display(size: Size<Pixels>, scale: f32) -> Self {
        Self::Display(cover_size(size.width, size.height, scale))
    }

    fn size(self) -> CoverSize {
        match self {
            Self::Return => RETURN_SIZE,
            Self::Display(size) => size,
        }
    }

    fn bytes(self) -> usize {
        self.size().rgba_bytes()
    }

    fn satisfies(self, requested: Self) -> bool {
        self.size().satisfies(requested.size())
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CoverKey {
    url: Arc<str>,
    resolution: CoverResolution,
}

struct CoverRequest {
    distance: Pixels,
    key: CoverKey,
}

#[derive(Clone, Copy)]
enum CoverUse {
    Visible,
    Warm,
}

struct DecodedCover {
    image: Arc<RenderImage>,
    bytes: usize,
    used: Instant,
}

struct LoadingCover {
    _task: Task<()>,
    views: HashSet<EntityId>,
    state: Arc<CoverLoad>,
}

impl Drop for LoadingCover {
    fn drop(&mut self) {
        self.state.cancel_and_release_slot();
    }
}

#[repr(u8)]
enum LoadState {
    Queued,
    Running,
    Cancelled,
}

struct CoverLoad {
    state: AtomicU8,
    scope: ReadScope,
}

impl Default for CoverLoad {
    fn default() -> Self {
        Self {
            state: AtomicU8::new(LoadState::Queued as u8),
            scope: ReadScope::default(),
        }
    }
}

impl CoverLoad {
    fn start(&self) -> bool {
        self.state
            .compare_exchange(
                LoadState::Queued as u8,
                LoadState::Running as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn cancel_and_release_slot(&self) -> bool {
        self.scope.cancel();
        self.state.swap(LoadState::Cancelled as u8, Ordering::AcqRel) == LoadState::Queued as u8
    }

    fn cancelled(&self) -> bool {
        self.state.load(Ordering::Acquire) == LoadState::Cancelled as u8
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FeedCoverFrame {
    Home,
    Search,
    AdjacentPlayback,
    #[default]
    Other,
}

#[derive(Default)]
struct CoverWindow {
    frame: FeedCoverFrame,
    home: HashSet<CoverKey>,
    active: HashSet<CoverKey>,
    retained: HashSet<CoverKey>,
    warm: HashSet<CoverKey>,
    nearby: Vec<CoverRequest>,
}

impl CoverWindow {
    fn begin_frame(&mut self, frame: FeedCoverFrame) -> HashSet<CoverKey> {
        let previous = mem::take(&mut self.active);
        if frame != FeedCoverFrame::AdjacentPlayback {
            self.retained.clear();
        } else if matches!(self.frame, FeedCoverFrame::Home | FeedCoverFrame::Search) {
            self.retained.clone_from(&previous);
        }
        self.warm.clear();
        self.nearby.clear();
        self.frame = frame;
        previous
    }

    fn holds(&self, key: &CoverKey) -> bool {
        self.active.contains(key) || self.retained.contains(key)
    }

    fn use_cover(&mut self, key: CoverKey, usage: CoverUse) {
        if self.frame == FeedCoverFrame::Home {
            self.home.insert(key.clone());
        }
        match usage {
            CoverUse::Visible => self.active.insert(key),
            CoverUse::Warm => self.warm.insert(key),
        };
    }
}

struct WarmBudget {
    limit: usize,
    reserved: HashSet<CoverKey>,
    bytes: usize,
}

impl WarmBudget {
    fn reserve(&mut self, key: &CoverKey, bytes: usize) -> bool {
        if self.reserved.contains(key) {
            return true;
        }
        let total = self.bytes.saturating_add(bytes);
        if total > self.limit {
            return false;
        }
        self.reserved.insert(key.clone());
        self.bytes = total;
        true
    }
}

#[derive(Default)]
struct ReleasedCovers {
    shared: Vec<Arc<RenderImage>>,
    unshared: Vec<Arc<RenderImage>>,
    waiters: HashSet<EntityId>,
}

#[derive(Default)]
struct FeedCovers {
    #[cfg(feature = "memory-soak")]
    painted: Option<HashSet<Arc<str>>>,
    loading: HashMap<CoverKey, LoadingCover>,
    decoded: HashMap<CoverKey, DecodedCover>,
    failed: VecDeque<(Arc<str>, Instant)>,
    waiting_for_capacity: HashSet<EntityId>,
    windows: HashMap<WindowId, CoverWindow>,
    bytes: usize,
}

impl Global for FeedCovers {}

#[cfg(feature = "memory-soak")]
pub(super) fn painted(id: gpui::ImageId, cx: &mut App) {
    if let Some(covers) = cx.try_global::<FeedCovers>()
        && covers.painted.is_some()
        && let Some((key, _)) = covers.decoded.iter().find(|(_, cover)| cover.image.id == id)
    {
        let url = key.url.clone();
        cx.global_mut::<FeedCovers>().painted.get_or_insert_default().insert(url);
    }
}

#[cfg(feature = "memory-soak")]
pub fn take_painted_covers(cx: &mut App) -> HashSet<Arc<str>> {
    FeedCovers::ensure(cx);
    let covers = cx.global_mut::<FeedCovers>();
    let painted = covers.painted.get_or_insert_default();
    if covers.windows.values().any(|window| window.active.iter().any(|key| !painted.contains(&key.url))) {
        return HashSet::new();
    }
    mem::take(painted)
}

impl FeedCovers {
    fn cached(&self, key: &CoverKey) -> Option<CoverKey> {
        if self.decoded.contains_key(key) {
            return Some(key.clone());
        }
        self.decoded
            .keys()
            .filter(|cached| cached.url == key.url)
            .max_by_key(|cached| {
                (cached.resolution.satisfies(key.resolution), cached.resolution.bytes())
            })
            .cloned()
    }

    fn loading_key(&self, key: &CoverKey) -> Option<CoverKey> {
        if self.loading.contains_key(key) {
            return Some(key.clone());
        }
        self.loading.keys().find(|pending| pending.url == key.url).cloned()
    }

    fn retry_allowed(&mut self, key: &CoverKey, now: Instant) -> bool {
        while self.failed.front().is_some_and(|(_, retry)| *retry <= now) {
            self.failed.pop_front();
        }
        !self.failed.iter().any(|(url, _)| *url == key.url)
    }

    fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
            cx.on_window_closed(|cx, window| {
                cx.global_mut::<Self>().windows.remove(&window);
                Self::trim(cx);
            })
            .detach();
        }
    }

    fn image(
        key: CoverKey,
        visibility: Visibility,
        window: &Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        Self::ensure(cx);
        let window_id = window.window_handle().window_id();
        let view = window.current_view();
        let covers = cx.global_mut::<Self>();
        match visibility {
            Visibility::Visible => {}
            Visibility::Distant => return None,
            Visibility::Nearby(distance) => {
                covers
                    .windows
                    .entry(window_id)
                    .or_default()
                    .nearby
                    .push(CoverRequest { key, distance });
                return None;
            }
        }

        let now = Instant::now();
        let mut fallback = None;
        if let Some(displayed) = covers.cached(&key)
            && let Some(cover) = covers.decoded.get_mut(&displayed)
        {
            cover.used = now;
            let image = cover.image.clone();
            let sufficient = displayed.resolution.satisfies(key.resolution);
            covers
                .windows
                .entry(window_id)
                .or_default()
                .use_cover(displayed, CoverUse::Visible);
            if sufficient {
                return Some(image);
            }
            fallback = Some(image);
        }

        if let Some(pending) = covers.loading_key(&key)
            && let Some(loading) = covers.loading.get_mut(&pending)
        {
            loading.views.insert(view);
            covers
                .windows
                .entry(window_id)
                .or_default()
                .use_cover(pending, CoverUse::Visible);
        } else if covers.retry_allowed(&key, now) {
            if covers.loading.len() >= MAX_LOADS {
                covers.waiting_for_capacity.insert(view);
            } else {
                covers
                    .windows
                    .entry(window_id)
                    .or_default()
                    .use_cover(key.clone(), CoverUse::Visible);
                Self::start_loading(key, Some(view), now, cx);
            }
        }
        fallback
    }

    fn start_loading(key: CoverKey, view: Option<EntityId>, now: Instant, cx: &mut App) {
        let priority = if view.is_some() {
            gpui::Priority::Medium
        } else {
            gpui::Priority::Low
        };
        let app = ui_core::services::application(cx);
        let source = key.clone();
        let state = Arc::new(CoverLoad::default());
        let context = state.scope.context(if view.is_some() {
            Priority::Cover
        } else {
            Priority::Background
        });
        let loading_state = state.clone();
        let load = cx.background_executor().spawn_with_priority(
            priority,
            ui_core::network::load_image(context, move || {
                if !loading_state.start() {
                    return None;
                }
                let size = source.resolution.size();
                let bytes = app
                    .catalog()
                    .sized_cover(&source.url, size)
                    .inspect_err(|error| {
                        if !loading_state.cancelled() {
                            eprintln!("请求首页封面失败：{error}");
                        }
                    })
                    .ok()?;
                if loading_state.cancelled() {
                    return None;
                }
                raster::decode(&bytes, |_| (size, Fit::Center)).map(|decoded| decoded.image)
            }),
        );
        let task = cx.spawn({
            let key = key.clone();
            async move |cx| {
                let image = load.await;
                cx.update(|cx| Self::loaded(key, now, image, cx));
            }
        });
        cx.global_mut::<Self>().loading.insert(
            key,
            LoadingCover {
                _task: task,
                views: view.into_iter().collect(),
                state,
            },
        );
    }

    fn reserved_bytes(&self, key: &CoverKey) -> usize {
        self.decoded
            .get(key)
            .map_or_else(|| key.resolution.bytes(), |cover| cover.bytes)
    }

    fn warm_budget(&self, limit: usize) -> WarmBudget {
        let reserved = self
            .windows
            .values()
            .flat_map(|window| window.active.iter().chain(&window.retained).chain(&window.warm))
            .chain(self.loading.keys())
            .cloned()
            .collect::<HashSet<_>>();
        let bytes = reserved
            .iter()
            .fold(0usize, |total, key| total.saturating_add(self.reserved_bytes(key)));
        WarmBudget { reserved, bytes, limit }
    }

    fn finish_frame(window_id: WindowId, cx: &mut App) {
        let limit = ImageCache::budget(cx).feed;
        let covers = cx.global_mut::<Self>();
        let mut requests = covers
            .windows
            .get_mut(&window_id)
            .map(|window| mem::take(&mut window.nearby))
            .unwrap_or_default();
        if !requests.is_empty() && limit != 0 && covers.waiting_for_capacity.is_empty() {
            requests.sort_by(|a, b| f32::from(a.distance).total_cmp(&f32::from(b.distance)));
            let mut budget = covers.warm_budget(limit);
            let now = Instant::now();
            for CoverRequest { key, .. } in requests {
                let covers = cx.global_mut::<Self>();
                let cached = covers
                    .cached(&key)
                    .filter(|cached| cached.resolution.satisfies(key.resolution));
                let existing = cached.or_else(|| covers.loading_key(&key));
                let start = existing.is_none();
                if start
                    && (covers.loading.len() >= MAX_LOADS_WHILE_WARMING
                        || !covers.retry_allowed(&key, now))
                {
                    continue;
                }
                let key = existing.unwrap_or(key);
                if !budget.reserve(&key, covers.reserved_bytes(&key)) {
                    continue;
                }
                if let Some(cover) = covers.decoded.get_mut(&key) {
                    cover.used = now;
                }
                let Some(window) = covers.windows.get_mut(&window_id) else {
                    break;
                };
                window.use_cover(key.clone(), CoverUse::Warm);
                if start {
                    Self::start_loading(key, None, now, cx);
                }
            }
        }
        Self::trim(cx);
    }

    fn cancel_inactive_loads(&mut self) -> bool {
        let count = self.loading.len();
        self.loading.retain(|key, loading| {
            if self
                .windows
                .values()
                .any(|window| window.holds(key) || window.warm.contains(key))
            {
                return true;
            }
            for window in self.windows.values_mut() {
                window.home.remove(key);
            }
            !loading.state.cancel_and_release_slot()
        });
        self.loading.len() != count
    }

    fn loaded(key: CoverKey, used: Instant, image: Option<Arc<RenderImage>>, cx: &mut App) {
        let covers = cx.global_mut::<Self>();
        let Some(loading) = covers.loading.remove(&key) else {
            return;
        };
        let image = image.and_then(|image| {
            let bytes = image.as_bytes(0)?.len();
            Some((image, bytes))
        });
        match (loading.state.cancelled(), image) {
            (true, _) => covers.forget_cover(&key),
            (false, Some((image, bytes))) => {
                covers.bytes += bytes;
                covers.decoded.insert(key, DecodedCover { image, bytes, used });
            }
            (false, None) => {
                covers.forget_cover(&key);
                if covers.failed.len() == MAX_FAILURES {
                    covers.failed.pop_front();
                }
                covers.failed.push_back((key.url, Instant::now() + RETRY_DELAY));
            }
        }
        let mut waiters = mem::take(&mut covers.waiting_for_capacity);
        waiters.extend(loading.views.iter().copied());
        Self::trim(cx);
        for view in waiters {
            cx.notify(view);
        }
    }

    fn trim(cx: &mut App) {
        let limit = ImageCache::budget(cx).feed;
        let covers = cx.global_mut::<Self>();
        let waiters = if covers.cancel_inactive_loads() {
            mem::take(&mut covers.waiting_for_capacity)
        } else {
            HashSet::new()
        };
        let mut dropped = Vec::new();
        while let Some(image) = covers.evict(limit) {
            dropped.push(image);
        }
        for image in dropped {
            cx.drop_image(image, None);
        }
        for view in waiters {
            cx.notify(view);
        }
    }

    fn evict(&mut self, limit: usize) -> Option<Arc<RenderImage>> {
        if self.bytes <= limit {
            return None;
        }
        let (key, _) = self
            .decoded
            .iter()
            .filter(|(key, _)| !self.windows.values().any(|window| window.holds(key)))
            .min_by_key(|(key, cover)| {
                let warm = self.windows.values().any(|window| window.warm.contains(key));
                (warm, cover.used)
            })?;
        let key = key.clone();
        self.forget_cover(&key);
        self.remove_decoded(&key)
    }

    fn release_home(&mut self, id: WindowId) -> ReleasedCovers {
        let mut released = ReleasedCovers::default();
        let Some(used) = self.windows.get_mut(&id) else {
            return released;
        };
        let keys = mem::take(&mut used.home);
        let mut recent = keys
            .iter()
            .filter_map(|key| {
                if key.resolution == CoverResolution::Return {
                    return None;
                }
                self.decoded.get(key).map(|cover| (used.holds(key), cover.used, key))
            })
            .collect::<Vec<_>>();
        recent.sort_unstable_by_key(|(visible, used, _)| std::cmp::Reverse((*visible, *used)));
        let mut urls = HashSet::new();
        let recent = recent
            .into_iter()
            .filter(|(_, _, key)| urls.insert(key.url.clone()))
            .take(RETAINED_HOME_COVERS)
            .map(|(_, _, key)| (*key).clone())
            .collect::<HashSet<_>>();
        used.active.retain(|key| !keys.contains(key));
        used.retained.retain(|key| !keys.contains(key));
        used.warm.retain(|key| !keys.contains(key));
        used.nearby.clear();
        let loading_count = self.loading.len();
        for key in keys {
            if key.resolution == CoverResolution::Return {
                continue;
            }
            if self.windows.values().any(|window| {
                window.holds(&key) || window.warm.contains(&key) || window.home.contains(&key)
            }) {
                released
                    .shared
                    .extend(self.decoded.get(&key).map(|cover| cover.image.clone()));
            } else {
                if self
                    .loading
                    .get(&key)
                    .is_some_and(|loading| loading.state.cancel_and_release_slot())
                {
                    self.loading.remove(&key);
                }
                if let Some(image) = self.remove_decoded(&key) {
                    if recent.contains(&key) {
                        self.retain_small_cover(key.url, &image);
                    }
                    released.unshared.push(image);
                }
            }
        }
        if loading_count != self.loading.len() {
            released.waiters = mem::take(&mut self.waiting_for_capacity);
        }
        let mut small = self
            .decoded
            .iter()
            .filter(|&(key, _)| {
                key.resolution == CoverResolution::Return
                    && !self
                        .windows
                        .values()
                        .any(|used| used.holds(key) || used.warm.contains(key))
            })
            .map(|(key, cover)| (cover.used, key.clone()))
            .collect::<Vec<_>>();
        small.sort_unstable_by_key(|(used, _)| std::cmp::Reverse(*used));
        for (_, key) in small.into_iter().skip(RETAINED_HOME_COVERS) {
            self.forget_cover(&key);
            released.unshared.extend(self.remove_decoded(&key));
        }
        released
    }

    fn retain_small_cover(&mut self, url: Arc<str>, image: &RenderImage) {
        let key = CoverKey { url, resolution: CoverResolution::Return };
        if self.decoded.contains_key(&key) {
            return;
        }
        let size = image.size(0);
        let width: u32 = size.width.into();
        let height: u32 = size.height.into();
        let output = RETURN_SIZE;
        let (max_width, max_height) = (u32::from(output.width.get()), u32::from(output.height.get()));
        let Some(pixels) = image.as_bytes(0) else {
            return;
        };
        if width == 0
            || height == 0
            || (width <= max_width && height <= max_height)
            || pixels.len() != (width as usize * height as usize * 4)
        {
            return;
        }
        let ratio =
            (f64::from(max_width) / f64::from(width)).min(f64::from(max_height) / f64::from(height));
        let w = ((f64::from(width) * ratio).round() as u32).max(1);
        let h = ((f64::from(height) * ratio).round() as u32).max(1);
        let Some(bgra) = raster::reduce_bgra(pixels, width, height, w, h) else {
            return;
        };
        let bytes = bgra.len();
        let image = raster::render_bgra(bgra);
        self.bytes += bytes;
        self.decoded
            .insert(key, DecodedCover { image, bytes, used: Instant::now() });
    }

    fn forget_cover(&mut self, key: &CoverKey) {
        for window in self.windows.values_mut() {
            window.home.remove(key);
            window.active.remove(key);
            window.retained.remove(key);
            window.warm.remove(key);
        }
    }

    fn remove_decoded(&mut self, key: &CoverKey) -> Option<Arc<RenderImage>> {
        let cover = self.decoded.remove(key)?;
        self.bytes -= cover.bytes;
        Some(cover.image)
    }
}

pub fn begin_feed_cover_frame(window: &Window, frame: FeedCoverFrame, cx: &mut App) {
    FeedCovers::ensure(cx);
    let pressured = ui_core::services::CachePolicy::constrained(cx);
    let covers = cx.global_mut::<FeedCovers>();
    let window_id = window.window_handle().window_id();
    let current = covers.windows.entry(window_id).or_default();
    let previous = current.begin_frame(frame);
    if pressured {
        current.retained.clear();
    }
    window.defer(cx, move |window, cx| {
        let covers = cx.global::<FeedCovers>();
        if let Some(current) = covers.windows.get(&window_id) {
            for key in previous.difference(&current.active) {
                if let Some(cover) = covers.decoded.get(key) {
                    let _ = window.drop_image(cover.image.clone());
                }
            }
        }
        FeedCovers::finish_frame(window_id, cx);
    });
}

pub fn release_home_covers(window: &mut Window, cx: &mut App) {
    if !cx.has_global::<FeedCovers>() {
        return;
    }
    let released = cx
        .global_mut::<FeedCovers>()
        .release_home(window.window_handle().window_id());
    for image in released.shared {
        let _ = window.drop_image(image);
    }
    if !released.unshared.is_empty() {
        for image in released.unshared {
            cx.drop_image(image, Some(window));
        }
        ImageCache::schedule_collect(cx);
    }
    for view in released.waiters {
        cx.notify(view);
    }
}

pub(super) fn reclaim(cx: &mut App) {
    if !cx.has_global::<FeedCovers>() {
        return;
    }
    for window in cx.global_mut::<FeedCovers>().windows.values_mut() {
        window.nearby.clear();
        window.warm.clear();
        window.retained.clear();
    }
    FeedCovers::trim(cx);
}

pub(super) fn decoded_bytes(cx: &App) -> u64 {
    cx.try_global::<FeedCovers>().map_or(0, |covers| covers.bytes as u64)
}

pub(super) fn clear(window: &mut Window, cx: &mut App) {
    if cx.has_global::<FeedCovers>() {
        let covers = mem::take(cx.global_mut::<FeedCovers>());
        if !covers.decoded.is_empty() {
            for cover in covers.decoded.into_values() {
                cx.drop_image(cover.image, Some(window));
            }
            ImageCache::schedule_collect(cx);
        }
    }
}

pub fn feed_cover(url: Option<&str>) -> Div {
    div().size_full().child(FeedCover(url.map(Arc::from)))
}

pub(super) fn load_feed_cover(
    url: &str,
    size: Size<Pixels>,
    visibility: Visibility,
    window: &Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    FeedCovers::image(
        CoverKey {
            url: Arc::from(url),
            resolution: CoverResolution::for_display(size, window.scale_factor()),
        },
        visibility,
        window,
        cx,
    )
}

fn cover_placeholder(cx: &App) -> Div {
    div().size_full().rounded(super::COVER_RADIUS).bg(cx.theme().skeleton)
}

fn paint_cover(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    image: Arc<RenderImage>,
    window: &mut Window,
    _: &mut App,
) {
    if bounds.intersects(&window.content_mask().bounds) {
        let image_bounds = ObjectFit::Cover.get_bounds(bounds, image.size(0));
        let _ = window.paint_image(bounds, image_bounds, super::COVER_RADIUS.into(), image, 0, false);
    }
}

#[derive(IntoElement)]
struct FeedCover(Option<Arc<str>>);

impl RenderOnce for FeedCover {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        cover_placeholder(cx).children(self.0.map(|url| {
            canvas(
                move |bounds, window, cx| {
                    if bounds.is_empty() {
                        return None;
                    }
                    let visible = Visibility::for_window(bounds, window);
                    let key = CoverKey {
                        url,
                        resolution: CoverResolution::for_display(bounds.size, window.scale_factor()),
                    };
                    FeedCovers::image(key, visible, window, cx)
                },
                |bounds, image, window, cx| {
                    if let Some(image) = image {
                        paint_cover(bounds, image, window, cx);
                    }
                },
            )
            .size_full()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CACHE_BYTES: usize = 16 * 1024 * 1024;
    use image::DynamicImage;
    use super::super::render_cover;

    fn display(width: f32, height: f32, scale: f32) -> CoverResolution {
        CoverResolution::for_display(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height)), scale)
    }

    #[test]
    fn feed_cover_requests_match_the_painted_physical_size() {
        for (scale, expected) in [(1., (236, 133)), (1.25, (295, 166)), (2., (472, 266))] {
            let size = display(236., 132.75, scale).size();
            assert_eq!((size.width.get(), size.height.get()), expected);
        }
        assert!(display(236., 133., 1.).satisfies(display(235., 132., 1.)));
        assert!(!display(236., 133., 2.).satisfies(display(236., 133., 1.)));
    }

    #[test]
    fn adjacent_playback_retains_pixels_without_pinning_their_textures() {
        for frame in [FeedCoverFrame::Home, FeedCoverFrame::Search] {
            let mut window = CoverWindow::default();
            window.begin_frame(frame);
            let cover = CoverKey {
                url: Arc::from("browse"),
                resolution: display(336., 189., 2.),
            };
            window.use_cover(cover.clone(), CoverUse::Visible);

            let previous = window.begin_frame(FeedCoverFrame::AdjacentPlayback);
            assert!(previous.difference(&window.active).eq([&cover]));
            assert!(window.begin_frame(FeedCoverFrame::AdjacentPlayback).is_empty());
            assert!(window.holds(&cover));
            assert!(!window.active.contains(&cover));
            window.begin_frame(FeedCoverFrame::Other);
            assert!(!window.holds(&cover));
            assert_eq!(window.home.contains(&cover), frame == FeedCoverFrame::Home);
        }
    }

    #[test]
    fn releasing_home_covers_preserves_images_in_use_in_another_window() {
        let mut covers = FeedCovers::default();
        let home = WindowId::from(1);
        let search = WindowId::from(2);
        let other_home = WindowId::from(3);
        let key = |url| CoverKey {
            url: Arc::from(url),
            resolution: display(480., 270., 1.),
        };
        let own = key("own");
        let visible = key("visible");
        let retained = key("retained");
        for key in [&own, &visible, &retained] {
            covers.decoded.insert(
                key.clone(),
                DecodedCover {
                    image: render_cover(DynamicImage::new_rgba8(1, 1)),
                    bytes: 4,
                    used: Instant::now(),
                },
            );
            covers.bytes += 4;
        }
        covers.windows.insert(
            home,
            CoverWindow {
                frame: FeedCoverFrame::Other,
                home: HashSet::from([own.clone(), visible.clone(), retained.clone()]),
                ..CoverWindow::default()
            },
        );
        covers.windows.entry(search).or_default().active.insert(visible.clone());
        covers
            .windows
            .entry(other_home)
            .or_default()
            .home
            .insert(retained.clone());

        let released = covers.release_home(home);

        assert_eq!(released.unshared.len(), 1);
        assert_eq!(released.shared.len(), 2);
        assert_eq!(covers.bytes, 8);
        assert!(!covers.decoded.contains_key(&own));
        assert!(covers.decoded.contains_key(&visible));
        assert!(covers.decoded.contains_key(&retained));
        assert!(covers.release_home(home).shared.is_empty());
    }

    #[test]
    fn a_released_full_size_cover_leaves_only_a_small_return_image() {
        let mut covers = FeedCovers::default();
        let window = WindowId::from(1);
        let key = CoverKey {
            url: Arc::from("owned"),
            resolution: display(336., 189., 2.),
        };
        let full = render_cover(DynamicImage::new_rgba8(672, 378));
        let bytes = full.as_bytes(0).unwrap().len();
        covers.bytes = bytes;
        covers
            .decoded
            .insert(key.clone(), DecodedCover { image: full, bytes, used: Instant::now() });
        covers.windows.entry(window).or_default().home.insert(key.clone());
        let released = covers.release_home(window);
        assert_eq!(released.unshared.len(), 1);
        assert!(!covers.decoded.contains_key(&key));
        assert_eq!(covers.bytes, 192 * 108 * 4);
        assert!(matches!(
            covers.cached(&key),
            Some(CoverKey { resolution: CoverResolution::Return, .. })
        ));
    }

    #[test]
    fn releasing_home_covers_cancels_unshared_in_flight_decodes() {
        let mut covers = FeedCovers::default();
        let home = WindowId::from(1);
        let other = WindowId::from(2);
        let owned = CoverKey {
            url: Arc::from("owned"),
            resolution: display(336., 189., 2.),
        };
        let shared = CoverKey {
            url: Arc::from("shared"),
            resolution: display(336., 189., 2.),
        };
        let running = CoverKey {
            url: Arc::from("running"),
            resolution: display(336., 189., 2.),
        };
        for key in [owned.clone(), shared.clone(), running.clone()] {
            covers.loading.insert(
                key.clone(),
                LoadingCover {
                    _task: Task::ready(()),
                    views: HashSet::new(),
                    state: Arc::default(),
                },
            );
            covers.windows.entry(home).or_default().home.insert(key);
        }
        covers.windows.entry(other).or_default().active.insert(shared.clone());
        assert!(covers.loading.get(&running).unwrap().state.start());

        covers.release_home(home);

        assert!(!covers.loading.contains_key(&owned));
        assert!(covers.loading.contains_key(&shared));
        assert!(covers.loading.get(&running).unwrap().state.cancelled());
    }

    #[test]
    fn cancelling_a_queued_cover_prevents_the_request_from_starting() {
        let queued = CoverLoad::default();
        assert!(queued.cancel_and_release_slot());
        assert!(!queued.start());
        assert!(queued.cancelled());

        let running = CoverLoad::default();
        assert!(running.start());
        assert!(!running.cancel_and_release_slot());
        assert!(!running.cancel_and_release_slot());
        assert!(running.cancelled());
    }

    #[test]
    fn scrolling_frees_old_load_slots_and_keeps_visible_and_nearby_shared_loads() {
        let mut covers = FeedCovers::default();
        let window = WindowId::from(1);
        let other = WindowId::from(2);
        let keys = (0..MAX_LOADS)
            .map(|i| CoverKey {
                url: Arc::from(format!("cover-{i}")),
                resolution: display(336., 189., 2.),
            })
            .collect::<Vec<_>>();
        let cancelled = keys
            .iter()
            .map(|key| {
                let state = Arc::default();
                covers.loading.insert(
                    key.clone(),
                    LoadingCover {
                        _task: Task::ready(()),
                        views: HashSet::new(),
                        state: Arc::clone(&state),
                    },
                );
                state
            })
            .collect::<Vec<_>>();
        let first = covers.windows.entry(window).or_default();
        first.begin_frame(FeedCoverFrame::Home);
        for key in &keys {
            first.use_cover(key.clone(), CoverUse::Visible);
        }
        first.begin_frame(FeedCoverFrame::Home);
        first.use_cover(keys[0].clone(), CoverUse::Warm);
        covers
            .windows
            .entry(other)
            .or_default()
            .use_cover(keys[1].clone(), CoverUse::Visible);

        assert!(covers.loading.get(&keys[2]).unwrap().state.start());
        assert!(covers.cancel_inactive_loads());
        assert_eq!(covers.loading.len(), 3);
        assert_eq!(covers.windows[&window].home.len(), 2);
        assert!(!cancelled[0].cancelled());
        assert!(!cancelled[1].cancelled());
        assert!(cancelled[2..].iter().all(|cancelled| cancelled.cancelled()));
        assert!(!covers.cancel_inactive_loads());

        covers
            .windows
            .get_mut(&window)
            .unwrap()
            .begin_frame(FeedCoverFrame::Home);
        assert!(covers.cancel_inactive_loads());
        assert!(cancelled[0].cancelled());
        assert!(!covers.windows[&window].home.contains(&keys[0]));
        assert!(covers.loading.contains_key(&keys[1]));
    }

    #[test]
    fn cached_feed_cover_prefers_an_exact_fit_to_a_larger_fallback() {
        let mut covers = FeedCovers::default();
        let url = Arc::<str>::from("https://i0.hdslb.com/cover.jpg");
        let now = Instant::now();
        let request = CoverKey {
            url: url.clone(),
            resolution: display(236., 133., 1.),
        };
        for resolution in [CoverResolution::Return, display(236., 133., 2.), request.resolution] {
            let key = CoverKey { url: url.clone(), resolution };
            covers.decoded.insert(
                key.clone(),
                DecodedCover {
                    image: render_cover(DynamicImage::new_rgba8(1, 1)),
                    bytes: 4,
                    used: now,
                },
            );
            assert!(covers.cached(&request).is_some_and(|selected| selected == key));
        }
    }

    #[test]
    fn visible_covers_survive_pressure_without_refetching_overscan() {
        let mut covers = FeedCovers::default();
        let id = WindowId::from(1);
        let resolution = display(1200., 675., 2.);
        let now = Instant::now();
        let keys = ["first", "second", "nearby"].map(|url| CoverKey { url: Arc::from(url), resolution });
        let [first, second, nearby] = keys;
        let window = covers.windows.entry(id).or_default();
        window.begin_frame(FeedCoverFrame::Home);
        window.use_cover(first.clone(), CoverUse::Visible);
        window.use_cover(second.clone(), CoverUse::Visible);
        window.use_cover(nearby.clone(), CoverUse::Warm);
        for key in [first, second, nearby.clone()] {
            let bytes = resolution.bytes();
            covers.decoded.insert(
                key,
                DecodedCover {
                    image: render_cover(DynamicImage::new_rgba8(1, 1)),
                    bytes,
                    used: now,
                },
            );
            covers.bytes += bytes;
        }

        assert!(covers.evict(CACHE_BYTES).is_some());
        assert!(covers.evict(CACHE_BYTES).is_none());
        assert!(covers.bytes > CACHE_BYTES);
        assert!(!covers.decoded.contains_key(&nearby));
        assert!(!covers.warm_budget(CACHE_BYTES).reserve(&nearby, resolution.bytes()));
    }

    #[test]
    fn warm_admission_counts_pending_loads_but_not_cold_entries() {
        let mut covers = FeedCovers::default();
        let id = WindowId::from(1);
        let resolution = display(960., 540., 2.);
        let now = Instant::now();
        let [visible, pending, nearby, cold] = ["visible", "pending", "nearby", "cold"]
            .map(|url| CoverKey { url: Arc::from(url), resolution });
        covers
            .windows
            .entry(id)
            .or_default()
            .use_cover(visible, CoverUse::Visible);
        covers.decoded.insert(
            cold,
            DecodedCover {
                image: render_cover(DynamicImage::new_rgba8(1, 1)),
                bytes: CACHE_BYTES,
                used: now,
            },
        );
        covers.bytes = CACHE_BYTES;

        assert!(covers.warm_budget(CACHE_BYTES).reserve(&nearby, resolution.bytes()));
        covers.loading.insert(
            pending,
            LoadingCover {
                _task: Task::ready(()),
                views: HashSet::new(),
                state: Arc::default(),
            },
        );
        assert!(!covers.warm_budget(CACHE_BYTES).reserve(&nearby, resolution.bytes()));
    }
}
