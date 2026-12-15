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
    image_cache::ImageCache,
    raster::{self, Fit},
};
use app_core::{
    CoverSize,
    network::{Priority, ReadScope},
};
use gpui::{AppContext, BorrowAppContext, Entity};
use gpui_kit::{App, Div, EntityId, Global, ObjectFit, RenderImage, Task, Window, WindowId};
use super::image_policy::{Motion, Visibility, FAST_UPLOADS, MAX_LOADS, MAX_LOADS_WHILE_WARMING};

const RETAINED_HOME_COVERS: usize = 16;
const MAX_DECODED: usize = 256;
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
        let size = self.size();
        let target = requested.size();
        size.satisfies(target)
            || (self.compatible(requested)
                && size.width >= target.width
                && size.height >= target.height
                && size.rgba_bytes() <= target.rgba_bytes().saturating_mul(2))
    }

    fn compatible(self, other: Self) -> bool {
        let a = self.size();
        let b = other.size();
        let (w, h) = (u32::from(a.width.get()), u32::from(a.height.get()));
        let (x, y) = (u32::from(b.width.get()), u32::from(b.height.get()));
        (w * y).abs_diff(h * x) <= w.max(h).max(x).max(y)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CoverKey {
    url: Arc<str>,
    resolution: CoverResolution,
}

struct CoverRequest {
    priority: f32,
    motion: Motion,
    view: Option<EntityId>,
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
    reads: HashMap<CoverKey, Entity<()>>,
    retained: HashSet<CoverKey>,
    warm: HashSet<CoverKey>,
    requests: Vec<CoverRequest>,
    frame_time: Option<Instant>,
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
        self.requests.clear();
        self.frame = frame;
        previous
    }

    fn observe(&mut self, key: &CoverKey, cx: &mut App) {
        if let Some(marker) = self.reads.get(key) {
            marker.read(cx);
        } else {
            let marker = cx.new(|_| ());
            marker.read(cx);
            self.reads.insert(key.clone(), marker);
        }
    }

    fn retain_cached_views(&mut self, cx: &App) {
        self.reads.retain(|key, marker| {
            if self.active.contains(key) {
                return true;
            }
            if cx.is_read_without_view(marker.entity_id()) {
                self.active.insert(key.clone());
                return true;
            }
            false
        });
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
    previews: Vec<(Arc<str>, Arc<RenderImage>)>,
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
    failed: VecDeque<(CoverKey, Instant)>,
    recommendations: HashSet<CoverKey>,
    previews: Option<Task<()>>,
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
        cx.global_mut::<FeedCovers>()
            .painted
            .get_or_insert_default()
            .insert(url);
    }
}

#[cfg(feature = "memory-soak")]
pub fn take_painted_covers(cx: &mut App) -> HashSet<Arc<str>> {
    FeedCovers::ensure(cx);
    let covers = cx.global_mut::<FeedCovers>();
    let painted = covers.painted.get_or_insert_default();
    if covers
        .windows
        .values()
        .any(|window| window.active.iter().any(|key| !painted.contains(&key.url)))
    {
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
            .filter(|cached| cached.url == key.url && cached.resolution.compatible(key.resolution))
            .max_by_key(|cached| {
                let sufficient = cached.resolution.satisfies(key.resolution);
                let bytes = cached.resolution.bytes();
                (sufficient, if sufficient { usize::MAX - bytes } else { bytes })
            })
            .cloned()
    }

    fn loading_key(&self, key: &CoverKey) -> Option<CoverKey> {
        self.loading
            .keys()
            .find(|pending| pending.url == key.url && pending.resolution.compatible(key.resolution))
            .cloned()
    }

    fn retry_allowed(&mut self, key: &CoverKey, now: Instant) -> bool {
        while self.failed.front().is_some_and(|(_, retry)| *retry <= now) {
            self.failed.pop_front();
        }
        !self.failed.iter().any(|(failed, _)| failed == key)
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
        if visibility == Visibility::Distant {
            return None;
        }
        let window_id = window.window_handle().window_id();
        if cx
            .global::<Self>()
            .windows
            .get(&window_id)
            .and_then(|state| state.frame_time)
            != Some(window.frame_time())
        {
            begin_feed_cover_frame(window, FeedCoverFrame::Other, cx);
        }
        let motion = ImageCache::motion(window, cx);
        let view = window.current_view();
        if let Visibility::Nearby(distance) = visibility {
            cx.global_mut::<Self>()
                .windows
                .entry(window_id)
                .or_default()
                .requests
                .push(CoverRequest { key, priority: distance, motion, view: None });
            return None;
        }

        cx.update_global::<Self, _>(|covers, cx| {
            let cached = covers.cached(&key);
            let now = Instant::now();
            let current = covers.windows.entry(window_id).or_default();
            let mut fallback = None;
            if let Some(displayed) = cached
                && let Some(cover) = covers.decoded.get_mut(&displayed)
            {
                cover.used = now;
                let image = cover.image.clone();
                let sufficient = displayed.resolution.satisfies(key.resolution);
                current.observe(&displayed, cx);
                current.use_cover(displayed, CoverUse::Visible);
                if sufficient {
                    return Some(image);
                }
                fallback = Some(image);
            }

            let pending = covers.loading_key(&key);
            let current = covers.windows.entry(window_id).or_default();
            if let Some(pending) = pending
                && let Some(loading) = covers.loading.get_mut(&pending)
            {
                loading.views.insert(view);
                current.observe(&pending, cx);
                current.use_cover(pending, CoverUse::Visible);
            } else if !motion.fast() {
                current.observe(&key, cx);
                let rank = current.requests.len() as f32;
                current.requests.push(CoverRequest {
                    key,
                    view: Some(view),
                    motion,
                    priority: if motion.speed > 0. { -rank } else { rank },
                });
            }
            fallback
        })
    }

    fn start_loading(
        key: CoverKey,
        view: Option<EntityId>,
        approaching: bool,
        now: Instant,
        cx: &mut App,
    ) {
        let priority = if view.is_some() || approaching {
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
                let catalog = app.catalog();
                let decode = |bytes: Arc<[u8]>| {
                    if loading_state.cancelled() {
                        return None;
                    }
                    raster::decode(&bytes, |_| (size, Fit::Center)).map(|decoded| decoded.image)
                };
                super::thumbnail_or_original(catalog.sized_cover(&source.url, size), decode, || {
                    if loading_state.cancelled() {
                        return None;
                    }
                    decode(catalog.original_cover(&source.url).ok()?)
                })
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
        let Some(window) = covers.windows.get_mut(&window_id) else {
            return;
        };
        let mut requests = mem::take(&mut window.requests);
        requests.sort_by(|a, b| {
            b.view
                .is_some()
                .cmp(&a.view.is_some())
                .then_with(|| a.priority.total_cmp(&b.priority))
        });
        let now = Instant::now();
        let mut budget = None;
        let mut fast_starts = 0;
        for CoverRequest { key, view, motion, .. } in requests {
            let covers = cx.global_mut::<Self>();
            let usage = if view.is_some() {
                CoverUse::Visible
            } else {
                if limit == 0 || !covers.waiting_for_capacity.is_empty() {
                    continue;
                }
                CoverUse::Warm
            };
            let cached = if view.is_none() {
                covers
                    .cached(&key)
                    .filter(|cached| cached.resolution.satisfies(key.resolution))
            } else {
                None
            };
            let existing = cached.or_else(|| covers.loading_key(&key));
            let start = existing.is_none();
            let key = existing.unwrap_or(key);
            if start {
                if !covers.retry_allowed(&key, now) {
                    continue;
                }
                if let Some(view) = view {
                    if covers.loading.len() >= MAX_LOADS {
                        covers.waiting_for_capacity.insert(view);
                        continue;
                    }
                } else if covers.loading.len() >= motion.prefetch_slots()
                    || (motion.fast() && fast_starts >= FAST_UPLOADS)
                {
                    continue;
                }
            }
            if view.is_none()
                && !budget
                    .get_or_insert_with(|| covers.warm_budget(limit))
                    .reserve(&key, covers.reserved_bytes(&key))
            {
                continue;
            }
            if let Some(cover) = covers.decoded.get_mut(&key) {
                cover.used = now;
            }
            if let Some(view) = view
                && let Some(loading) = covers.loading.get_mut(&key)
            {
                loading.views.insert(view);
            }
            covers
                .windows
                .entry(window_id)
                .or_default()
                .use_cover(key.clone(), usage);
            if start {
                fast_starts += usize::from(motion.fast());
                Self::start_loading(key, view, motion.speed != 0., now, cx);
            }
        }
        Self::trim(cx);
    }

    fn cancel_inactive_loads(&mut self) -> bool {
        let count = self.loading.len();
        self.loading.retain(|key, loading| {
            if self.recommendations.contains(key)
                || self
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
        covers.recommendations.remove(&key);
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
                covers.failed.push_back((key, Instant::now() + RETRY_DELAY));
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
        if self.bytes <= limit && self.decoded.len() <= MAX_DECODED {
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
                if key.resolution == CoverResolution::Return
                    || !key.resolution.compatible(CoverResolution::Return)
                {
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
        used.requests.clear();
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
                    self.recommendations.remove(&key);
                }
                if let Some(image) = self.remove_decoded(&key) {
                    if recent.contains(&key) {
                        released.previews.push((key.url, image.clone()));
                    }
                    released.unshared.push(image);
                }
            }
        }
        if loading_count != self.loading.len() {
            released.waiters = mem::take(&mut self.waiting_for_capacity);
        }
        released
    }

    fn store_previews(&mut self, previews: Vec<(CoverKey, DecodedCover)>) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::new();
        for (key, cover) in previews {
            if let std::collections::hash_map::Entry::Vacant(slot) = self.decoded.entry(key) {
                self.bytes += cover.bytes;
                slot.insert(cover);
            }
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
            dropped.extend(self.remove_decoded(&key));
        }
        dropped
    }

    fn small_cover((url, image): (Arc<str>, Arc<RenderImage>)) -> Option<(CoverKey, DecodedCover)> {
        let key = CoverKey { url, resolution: CoverResolution::Return };
        let size = image.size(0);
        let width: u32 = size.width.into();
        let height: u32 = size.height.into();
        let output = RETURN_SIZE;
        let (max_width, max_height) = (u32::from(output.width.get()), u32::from(output.height.get()));
        let pixels = image.as_bytes(0)?;
        if width == 0
            || height == 0
            || (width <= max_width && height <= max_height)
            || pixels.len() != (width as usize * height as usize * 4)
        {
            return None;
        }
        let ratio =
            (f64::from(max_width) / f64::from(width)).min(f64::from(max_height) / f64::from(height));
        let w = ((f64::from(width) * ratio).round() as u32).max(1);
        let h = ((f64::from(height) * ratio).round() as u32).max(1);
        let bgra = raster::reduce_bgra(pixels, width, height, w, h)?;
        let bytes = bgra.len();
        let image = raster::render_bgra(bgra);
        Some((key, DecodedCover { image, bytes, used: Instant::now() }))
    }

    fn forget_cover(&mut self, key: &CoverKey) {
        for window in self.windows.values_mut() {
            window.home.remove(key);
            window.active.remove(key);
            window.reads.remove(key);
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

pub(super) fn decoded(url: &str, cx: &App) -> Option<Arc<RenderImage>> {
    let covers = cx.try_global::<FeedCovers>()?;
    let key = covers.cached(&CoverKey {
        url: url.into(),
        resolution: CoverResolution::Display(CoverSize::VIDEO),
    })?;
    Some(covers.decoded.get(&key)?.image.clone())
}

pub fn begin_feed_cover_frame(window: &Window, frame: FeedCoverFrame, cx: &mut App) {
    FeedCovers::ensure(cx);
    let pressured = ImageCache::pressured(cx);
    let covers = cx.global_mut::<FeedCovers>();
    let window_id = window.window_handle().window_id();
    let current = covers.windows.entry(window_id).or_default();
    current.frame_time = Some(window.frame_time());
    let previous = current.begin_frame(frame);
    if pressured {
        current.retained.clear();
    }
    window.defer(cx, move |window, cx| {
        cx.update_global::<FeedCovers, _>(|covers, cx| {
            if let Some(current) = covers.windows.get_mut(&window_id) {
                current.retain_cached_views(cx);
                for key in previous.difference(&current.active) {
                    if let Some(cover) = covers.decoded.get(key) {
                        let _ = window.drop_image(cover.image.clone());
                    }
                }
            }
        });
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
    if !released.previews.is_empty() && !ImageCache::pressured(cx) {
        let previews = cx
            .background_executor()
            .spawn_with_priority(gpui::Priority::Low, async move {
                released
                    .previews
                    .into_iter()
                    .filter_map(FeedCovers::small_cover)
                    .collect()
            });
        let task = cx.spawn(async move |cx| {
            let previews = previews.await;
            cx.update(|cx| {
                if !ImageCache::pressured(cx) {
                    let dropped = cx.global_mut::<FeedCovers>().store_previews(previews);
                    for image in dropped {
                        cx.drop_image(image, None);
                    }
                    FeedCovers::trim(cx);
                }
            });
        });
        cx.global_mut::<FeedCovers>().previews = Some(task);
    }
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
    let covers = cx.global_mut::<FeedCovers>();
    covers.previews = None;
    covers.recommendations.clear();
    for window in covers.windows.values_mut() {
        window.requests.retain(|request| request.view.is_some());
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
    super::display_cover(url, ObjectFit::Cover, super::COVER_RADIUS)
}

pub(super) fn warm_recommendation(url: &str, cx: &mut App) {
    FeedCovers::ensure(cx);
    let limit = ImageCache::budget(cx).feed;
    let covers = cx.global_mut::<FeedCovers>();
    let key = CoverKey {
        url: url.into(),
        resolution: CoverResolution::Display(CoverSize::VIDEO),
    };
    let now = Instant::now();
    if limit != 0
        && covers.waiting_for_capacity.is_empty()
        && covers.loading.len() < MAX_LOADS_WHILE_WARMING
        && covers.loading_key(&key).is_none()
        && !covers
            .cached(&key)
            .is_some_and(|cached| cached.resolution.satisfies(key.resolution))
        && covers.retry_allowed(&key, now)
        && covers.warm_budget(limit).reserve(&key, key.resolution.bytes())
    {
        covers.recommendations.insert(key.clone());
        FeedCovers::start_loading(key, None, false, now, cx);
    }
}

pub(super) fn load(
    url: Arc<str>,
    size: CoverSize,
    visibility: Visibility,
    window: &Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    FeedCovers::image(
        CoverKey { url, resolution: CoverResolution::Display(size) },
        visibility,
        window,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const CACHE_BYTES: usize = 16 * 1024 * 1024;
    use image::DynamicImage;
    use super::super::render_cover;

    fn display(width: f32, height: f32, scale: f32) -> CoverResolution {
        CoverResolution::Display(super::super::cover_size(
            gpui_kit::px(width),
            gpui_kit::px(height),
            scale,
        ))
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
    fn different_pages_reuse_compatible_decodes_and_never_preview_another_crop() {
        let mut covers = FeedCovers::default();
        let key = |w, h| CoverKey {
            url: "shared".into(),
            resolution: display(w, h, 1.),
        };
        let home = key(480., 270.);
        let search = key(420., 237.);
        let poster = key(300., 400.);
        let image = render_cover(DynamicImage::new_rgba8(480, 270));
        let id = WindowId::from(1);
        let window = covers.windows.entry(id).or_default();
        window.begin_frame(FeedCoverFrame::Home);
        window.use_cover(home.clone(), CoverUse::Visible);
        covers.bytes = home.resolution.bytes();
        covers.decoded.insert(
            home.clone(),
            DecodedCover {
                image: image.clone(),
                bytes: covers.bytes,
                used: Instant::now(),
            },
        );
        window.begin_frame(FeedCoverFrame::Search);
        let hit = covers.cached(&search).unwrap();
        assert!(hit.resolution.satisfies(search.resolution));
        assert!(Arc::ptr_eq(&covers.decoded[&hit].image, &image));
        assert!(covers.cached(&poster).is_none());
        assert!(!hit.resolution.satisfies(display(960., 540., 1.)));
        covers.loading.insert(
            home,
            LoadingCover {
                _task: Task::ready(()),
                views: HashSet::new(),
                state: Arc::default(),
            },
        );
        assert!(covers.loading_key(&search).is_some());
        assert!(covers.loading_key(&poster).is_none());
    }

    #[test]
    fn thousands_of_cancelled_and_evicted_keys_leave_only_a_bounded_home_cache() {
        let mut covers = FeedCovers::default();
        let window = WindowId::from(1);
        let resolution = display(240., 135., 1.);
        let image = render_cover(DynamicImage::new_rgba8(1, 1));
        let budget = resolution.bytes() * 16;
        for i in 0..4096 {
            let key = CoverKey { url: format!("cover-{i}").into(), resolution };
            let current = covers.windows.entry(window).or_default();
            current.begin_frame(FeedCoverFrame::Home);
            current.use_cover(key.clone(), CoverUse::Visible);
            if i % 2 == 0 {
                covers.loading.insert(
                    key,
                    LoadingCover {
                        _task: Task::ready(()),
                        views: HashSet::new(),
                        state: Arc::default(),
                    },
                );
            } else {
                covers.bytes += resolution.bytes();
                covers.decoded.insert(
                    key,
                    DecodedCover {
                        image: image.clone(),
                        bytes: resolution.bytes(),
                        used: Instant::now(),
                    },
                );
            }
            covers.cancel_inactive_loads();
            while covers.evict(budget).is_some() {}
            assert!(covers.bytes <= budget);
            assert!(covers.windows[&window].home.len() <= 17);
        }
        assert!(covers.loading.is_empty());
        assert_eq!(covers.decoded.len(), 16);
        assert!(covers.evict(0).is_some());
        while covers.evict(0).is_some() {}
        assert_eq!(covers.windows[&window].home.len(), 1);
        assert_eq!(covers.bytes, resolution.bytes());
    }

    #[test]
    fn retained_views_keep_pending_covers_until_they_leave_the_window() {
        use gpui_kit::{
            Context, Entity, StyleRefinement, TestAppContext, TestDispatcher, component::Root, div,
            prelude::*, px,
        };

        struct Cell;
        impl Render for Cell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(100.)).h(px(50.)).child(feed_cover(Some("cached")))
            }
        }
        struct View(Option<Entity<Cell>>);
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                begin_feed_cover_frame(window, FeedCoverFrame::Other, cx);
                div().size_full().children(
                    self.0
                        .clone()
                        .map(|cell| cell.cached(StyleRefinement::default().size_full())),
                )
            }
        }
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let mut entity = None;
        let state = Arc::new(CoverLoad::default());
        let (_, cx) = app.add_window_view(|window, cx| {
            FeedCovers::ensure(cx);
            let key = CoverKey {
                url: "cached".into(),
                resolution: display(100., 50., window.scale_factor()),
            };
            cx.global_mut::<FeedCovers>().loading.insert(
                key,
                LoadingCover {
                    _task: Task::ready(()),
                    views: HashSet::new(),
                    state: state.clone(),
                },
            );
            let cell = cx.new(|_| Cell);
            let view = cx.new(|_| View(Some(cell)));
            entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = entity.unwrap();
        cx.run_until_parked();
        assert!(!state.cancelled());
        cx.update(|_, cx| cx.notify(view.entity_id()));
        cx.run_until_parked();
        assert!(!state.cancelled());
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.0 = None;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(state.cancelled());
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
        let previews = released
            .previews
            .into_iter()
            .filter_map(FeedCovers::small_cover)
            .collect();
        covers.store_previews(previews);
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
