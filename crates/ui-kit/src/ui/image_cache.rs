use app_core::network::{Priority, ReadContext, ReadScope};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::BorrowAppContext;
use gpui_kit::{
    Bounds, Pixels, App, AppContext, Asset, Entity, EntityId, Global, RenderImage, Window, WindowId,
};

use super::image_policy::{Budget, Motion, Uploads, Visibility, MAX_LOADS, MAX_LOADS_WHILE_WARMING};
use ui_core::services::CachePolicy;
use super::player::danmaku::ColoredLine;
use super::{CoverImage, CoverSource, CoverVariant};
use crate::gallery::pictures::{ThumbnailAsset, ThumbnailSource};
use ui_core::navigation::VisitKey;

const MAX_FAILURES: usize = 64;
const RETRY_DELAY: Duration = Duration::from_secs(30);

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ImageKey {
    Cover(CoverSource),
    Danmaku(ColoredLine),
    Thumbnail(ThumbnailSource),
}

pub(crate) trait PageImage: Asset {
    fn key(source: &Self::Source) -> ImageKey;
    fn image(output: &Self::Output) -> Option<&Arc<RenderImage>>;
}

impl ImageKey {
    fn follows_bounds(&self) -> bool {
        matches!(
            self,
            Self::Thumbnail(_) | Self::Cover(CoverSource { variant: CoverVariant::Contained(_), .. })
        )
    }

    fn pixels(&self, cx: &App) -> Option<Arc<RenderImage>> {
        match self {
            Self::Danmaku(source) => cx.peek_asset::<ColoredLine>(source).flatten(),
            Self::Cover(source) => cx.peek_asset::<CoverImage>(source).flatten(),
            Self::Thumbnail(source) => cx
                .peek_asset::<ThumbnailAsset>(source)
                .flatten()
                .map(|p| p.image.clone()),
        }
    }

    fn warm(&self, cx: &mut App) {
        match self {
            Self::Danmaku(source) => ImageCache::warm::<ColoredLine>(source, cx),
            Self::Cover(source) => ImageCache::warm::<CoverImage>(source, cx),
            Self::Thumbnail(source) => ImageCache::warm::<ThumbnailAsset>(source, cx),
        }
    }

    fn dispose(self, cx: &mut App, window: Option<&mut Window>) {
        let image = self.pixels(cx);
        match self {
            Self::Danmaku(source) => cx.remove_asset::<ColoredLine>(&source),
            Self::Cover(source) => cx.remove_asset::<CoverImage>(&source),
            Self::Thumbnail(source) => cx.remove_asset::<ThumbnailAsset>(&source),
        }
        if let Some(image) = image {
            cx.drop_image(image, window);
        }
    }
}

#[derive(Default)]
struct WindowClaims {
    visit: Option<u64>,
    viewport_bytes: usize,
    nearby: Vec<(f32, ImageKey, usize)>,
    motion: Motion,
    uploads: Uploads,
    fast: bool,
    images: HashSet<ImageKey>,
    waiting: HashSet<EntityId>,
}

#[derive(Clone, Copy)]
pub enum ImageClaimScope {
    Visit,
    Frame,
}

enum ClaimChange {
    None,
    NewVisit(HashSet<ImageKey>),
    PreviousFrame(HashSet<ImageKey>),
}

impl WindowClaims {
    fn begin_frame(&mut self, visit: u64, scope: ImageClaimScope) -> ClaimChange {
        if self.visit != Some(visit) {
            self.visit = Some(visit);
            self.nearby.clear();
            self.waiting.clear();
            ClaimChange::NewVisit(std::mem::take(&mut self.images))
        } else {
            let previous = match scope {
                ImageClaimScope::Frame => std::mem::take(&mut self.images),
                ImageClaimScope::Visit => self.images.extract_if(ImageKey::follows_bounds).collect(),
            };
            if previous.is_empty() {
                ClaimChange::None
            } else {
                ClaimChange::PreviousFrame(previous)
            }
        }
    }
}

enum Status {
    Pending { scope: ReadScope, priority: Priority },
    Ready(usize),
    Failed,
}

struct Entry {
    status: Status,
    used: Instant,
    scene_read: Entity<()>,
    last_visit: Option<VisitKey>,
}

#[derive(Default)]
pub(crate) struct ImageCache {
    windows: HashMap<WindowId, WindowClaims>,
    entries: HashMap<ImageKey, Entry>,
    variants: HashMap<Arc<str>, Vec<CoverVariant>>,
    pending: usize,
    collect_scheduled: bool,
    gpu_pressure: bool,
    #[cfg(target_os = "macos")]
    last_sample: Option<Instant>,
}

impl Global for ImageCache {}

impl ImageCache {
    pub(super) fn decoded_bytes(cx: &App) -> u64 {
        cx.try_global::<Self>().map_or(0, |cache| {
            cache
                .entries
                .values()
                .filter_map(|entry| match entry.status {
                    Status::Ready(bytes) => Some(bytes as u64),
                    Status::Pending { .. } | Status::Failed => None,
                })
                .sum()
        })
    }

    fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
            cx.observe_global::<CachePolicy>(|cx| {
                if CachePolicy::constrained(cx) {
                    for claims in cx.global_mut::<Self>().windows.values_mut() {
                        claims.nearby.clear();
                    }
                    Self::trim(cx, None, true);
                    super::feed_cover::reclaim(cx);
                    let app = ui_core::services::application(cx);
                    cx.background_executor()
                        .spawn(async move {
                            app.catalog().release_disk_backed_cache();
                            memory_allocator::collect();
                        })
                        .detach();
                }
            })
            .detach();
            cx.on_window_closed(|cx, window| {
                cx.global_mut::<Self>().windows.remove(&window);
                Self::trim(cx, None, true);
            })
            .detach();
        }
    }

    pub(super) fn motion(window: &Window, cx: &App) -> Motion {
        cx.try_global::<Self>()
            .and_then(|cache| cache.windows.get(&window.window_handle().window_id()))
            .map_or_default(|claims| claims.motion)
    }

    pub(super) fn set_motion(motion: Motion, window: &Window, cx: &mut App) -> Motion {
        let claims = cx
            .global_mut::<Self>()
            .windows
            .entry(window.window_handle().window_id())
            .or_default();
        claims.fast |= motion.fast();
        std::mem::replace(&mut claims.motion, motion)
    }

    pub(crate) fn paint(
        bounds: Bounds<Pixels>,
        image_bounds: Bounds<Pixels>,
        radius: Pixels,
        image: Arc<RenderImage>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        Self::ensure(cx);
        let admitted = cx.update_global::<Self, _>(|cache, cx| {
            let claims = cache.windows.entry(window.window_handle().window_id()).or_default();
            let frame = window.frame_time();
            let busy = claims.fast || frame.elapsed() >= Duration::from_millis(6);
            let admitted = claims.uploads.admit(image.id, frame, busy, cx);
            if !admitted && claims.uploads.redraws.insert(window.current_view()) {
                window.request_animation_frame();
            }
            admitted
        });
        if !admitted {
            return;
        }
        #[cfg(feature = "memory-soak")]
        let id = image.id;
        let _painted = window.paint_image(bounds, image_bounds, radius.into(), image, 0, false);
        #[cfg(feature = "memory-soak")]
        if _painted.is_ok() {
            super::feed_cover::painted(id, cx);
        }
    }

    pub(super) fn pressured(cx: &App) -> bool {
        CachePolicy::constrained(cx) || cx.try_global::<Self>().is_some_and(|cache| cache.gpu_pressure)
    }

    #[cfg(target_os = "macos")]
    fn sample_gpu(now: Instant, cx: &mut App) {
        let cache = cx.global_mut::<Self>();
        if cache
            .last_sample
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_millis(500))
        {
            return;
        }
        cache.last_sample = Some(now);
        let was_elevated = cache.gpu_pressure;
        cache.gpu_pressure = platform::memory_pressure::gpu_elevated(was_elevated);
        if cache.gpu_pressure && !was_elevated {
            cx.defer(|cx| {
                Self::trim(cx, None, true);
                super::feed_cover::reclaim(cx);
            });
        }
    }

    pub(super) fn budget(cx: &App) -> Budget {
        let bytes = cx.try_global::<Self>().map_or(0, |cache| {
            cache
                .windows
                .values()
                .fold(0usize, |sum, window| sum.saturating_add(window.viewport_bytes))
        });
        Budget::new(bytes, Self::pressured(cx))
    }

    pub(crate) fn visible<A: PageImage>(
        source: &A::Source,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        match Visibility::for_window(bounds, window, cx) {
            Visibility::Visible => return true,
            Visibility::Nearby(distance) => {
                let size =
                    super::cover_size(bounds.size.width, bounds.size.height, window.scale_factor());
                Self::nearby(A::key(source), distance, size.rgba_bytes(), window, cx);
            }
            Visibility::Distant => {}
        }
        false
    }

    fn nearby(key: ImageKey, distance: f32, bytes: usize, window: &Window, cx: &mut App) {
        if Self::pressured(cx) || Self::motion(window, cx).fast() {
            return;
        }
        Self::ensure(cx);
        let id = window.window_handle().window_id();
        let nearby = &mut cx.global_mut::<Self>().windows.entry(id).or_default().nearby;
        nearby.push((distance, key, bytes));
        if nearby.len() == 1 {
            window.defer(cx, move |_, cx| Self::preload(id, cx));
        }
    }

    fn preload(id: WindowId, cx: &mut App) {
        let Some(claims) = cx.global_mut::<Self>().windows.get_mut(&id) else {
            return;
        };
        let mut queue = std::mem::take(&mut claims.nearby);
        queue.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut remaining = Self::budget(cx).inactive;
        let mut seen = HashSet::new();
        for (_, key, bytes) in queue {
            let cache = cx.global::<Self>();
            if cache.pending >= MAX_LOADS_WHILE_WARMING {
                break;
            }
            if bytes > remaining || !seen.insert(key.clone()) {
                continue;
            }
            remaining -= bytes;
            if !cache.entries.contains_key(&key) {
                key.warm(cx);
            }
        }
    }

    pub fn use_image<A: PageImage>(
        source: &A::Source,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<A::Output> {
        Self::ensure(cx);
        let key = A::key(source);
        let id = window.window_handle().window_id();
        if !Self::ensure_started::<A>(source, &key, Priority::Cover, cx) {
            cx.global_mut::<Self>()
                .windows
                .entry(id)
                .or_default()
                .waiting
                .insert(window.current_view());
            return None;
        }
        Self::claim(&key, id, cx);
        window.use_asset::<A>(source, cx)
    }

    pub(super) fn warm<A: PageImage>(source: &A::Source, cx: &mut App) {
        Self::ensure(cx);
        let cache = cx.global::<Self>();
        if !Self::pressured(cx)
            && cache.pending < MAX_LOADS_WHILE_WARMING
            && cache.windows.values().all(|window| window.waiting.is_empty())
        {
            Self::ensure_started::<A>(source, &A::key(source), Priority::Background, cx);
        }
    }

    pub(super) fn cover(
        requested: &CoverSource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        Self::ensure(cx);
        let cache = cx.global::<Self>();
        let variants = cache
            .variants
            .get(&requested.url)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut load = requested.clone();
        let mut preview = None;
        let mut best_width = 0;
        for &variant in variants {
            if variant == requested.variant {
                continue;
            }
            let (CoverVariant::Contained(size), CoverVariant::Contained(target)) =
                (variant, requested.variant)
            else {
                continue;
            };
            let source = CoverSource { url: requested.url.clone(), variant };
            let key = ImageKey::Cover(source.clone());
            match cache.entries.get(&key).map(|entry| &entry.status) {
                Some(Status::Ready(_)) if size.satisfies(target) => {
                    return Self::use_image::<CoverImage>(&source, window, cx).flatten();
                }
                Some(Status::Ready(_)) if size.width.get() > best_width => {
                    preview = Some(source);
                    best_width = size.width.get();
                }
                Some(Status::Pending { .. }) if !variants.contains(&requested.variant) => {
                    load = source;
                }
                _ => {}
            }
        }
        if let Some(Some(image)) = Self::use_image::<CoverImage>(&load, window, cx) {
            return Some(image);
        }
        let source = preview?;
        let image = cx.peek_asset::<CoverImage>(&source).flatten()?;
        Self::claim(&ImageKey::Cover(source), window.window_handle().window_id(), cx);
        Some(image)
    }

    pub(crate) fn read_context(key: &ImageKey, cx: &App) -> ReadContext {
        match cx
            .try_global::<Self>()
            .and_then(|cache| cache.entries.get(key))
            .map(|entry| &entry.status)
        {
            Some(Status::Pending { scope, priority }) => scope.context(*priority),
            _ => ReadContext::current(),
        }
    }

    fn ensure_started<A: PageImage>(
        source: &A::Source,
        key: &ImageKey,
        priority: Priority,
        cx: &mut App,
    ) -> bool {
        let now = Instant::now();
        let cache = cx.global::<Self>();
        let expired = match cache.entries.get(key) {
            Some(entry)
                if matches!(entry.status, Status::Failed)
                    && now.duration_since(entry.used) >= RETRY_DELAY =>
            {
                true
            }
            Some(_) => return true,
            None => false,
        };
        if cache.pending >= MAX_LOADS {
            return false;
        }
        if expired {
            Self::dispose(vec![key.clone()], cx, None);
        }
        let scene_read = cx.new(|_| ());
        let load_id = scene_read.entity_id();
        let cache = cx.global_mut::<Self>();
        cache.entries.insert(
            key.clone(),
            Entry {
                status: Status::Pending { scope: ReadScope::default(), priority },
                used: now,
                scene_read,
                last_visit: None,
            },
        );
        if let ImageKey::Cover(source) = key
            && key.follows_bounds()
        {
            cache
                .variants
                .entry(source.url.clone())
                .or_default()
                .push(source.variant);
        }
        cache.pending += 1;
        let key = key.clone();
        cx.load_asset_with_completion::<A>(source, move |output, cx| {
            let bytes = A::image(output).map(|image| {
                (0..image.frame_count())
                    .filter_map(|index| image.as_bytes(index))
                    .map(<[u8]>::len)
                    .sum()
            });
            Self::loaded(&key, load_id, bytes, cx);
        });
        true
    }

    fn claim(key: &ImageKey, id: WindowId, cx: &mut App) {
        let cache = cx.global_mut::<Self>();
        let Some(entry) = cache.entries.get_mut(key) else {
            return;
        };
        if !matches!(entry.status, Status::Failed) {
            entry.used = Instant::now();
        }
        let scene_read = entry.scene_read.clone();
        let claims = cache.windows.entry(id).or_default();
        entry.last_visit = claims.visit.map(|visit| VisitKey { window: id, id: visit });
        if !matches!(key, ImageKey::Danmaku(_)) && !claims.images.contains(key) {
            claims.images.insert(key.clone());
        }
        scene_read.read(cx);
    }

    fn loaded(key: &ImageKey, load_id: EntityId, bytes: Option<usize>, cx: &mut App) {
        let cache = cx.global_mut::<Self>();
        let Some(entry) = cache.entries.get_mut(key) else {
            return;
        };
        if entry.scene_read.entity_id() != load_id || !matches!(entry.status, Status::Pending { .. }) {
            return;
        }
        cache.pending -= 1;
        let claimed = cache.windows.values().any(|claims| claims.images.contains(key));
        entry.status = bytes.map_or(Status::Failed, Status::Ready);
        if bytes.is_none() {
            entry.used = Instant::now();
        }
        Self::wake_waiting(cx);
        if !claimed || bytes.is_none() {
            cx.defer(|cx| Self::trim(cx, None, false));
        }
    }

    fn wake_waiting(cx: &mut App) {
        let cache = cx.global_mut::<Self>();
        let waiting: HashSet<_> = cache
            .windows
            .values_mut()
            .flat_map(|claims| claims.waiting.drain())
            .collect();
        for view in waiting {
            cx.notify(view);
        }
    }

    fn trim(cx: &mut App, window: Option<&mut Window>, cancel_inactive: bool) {
        let cache = cx.global::<Self>();
        let active = |key: &ImageKey, entry: &Entry| {
            cache.windows.values().any(|claims| claims.images.contains(key))
                || cx.is_read_without_view(entry.scene_read.entity_id())
        };
        let mut evicted = Vec::new();
        let mut unused = Vec::new();
        let mut failures = Vec::new();
        for (key, entry) in &cache.entries {
            match entry.status {
                Status::Ready(bytes) if !active(key, entry) => {
                    unused.push((entry.used, bytes, key.clone()));
                }
                Status::Pending { .. } if cancel_inactive && !active(key, entry) => {
                    evicted.push(key.clone());
                }
                Status::Failed if !active(key, entry) => failures.push((entry.used, key.clone())),
                _ => {}
            }
        }
        evicted.extend(evict_lru(unused, Self::budget(cx).inactive));
        failures.sort_unstable_by_key(|(used, _)| *used);
        let retain_from = failures.len().saturating_sub(MAX_FAILURES);
        evicted.extend(failures.into_iter().take(retain_from).map(|(_, key)| key));
        let freed_pixels = Self::dispose(evicted, cx, window);
        if freed_pixels && cancel_inactive {
            Self::schedule_collect(cx);
        }
    }

    fn dispose(keys: Vec<ImageKey>, cx: &mut App, mut window: Option<&mut Window>) -> bool {
        let mut freed_slot = false;
        let mut freed_pixels = false;
        for key in keys {
            let cache = cx.global_mut::<Self>();
            if let Some(entry) = cache.entries.remove(&key) {
                match entry.status {
                    Status::Pending { .. } => {
                        cache.pending -= 1;
                        freed_slot = true;
                    }
                    Status::Ready(bytes) => freed_pixels |= bytes != 0,
                    Status::Failed => {}
                }
                if let ImageKey::Cover(source) = &key
                    && let Some(variants) = cache.variants.get_mut(&source.url)
                {
                    variants.retain(|variant| *variant != source.variant);
                    if variants.is_empty() {
                        cache.variants.remove(&source.url);
                    }
                }
            }
            for claims in cache.windows.values_mut() {
                claims.images.remove(&key);
            }
            key.dispose(cx, window.as_deref_mut());
        }
        if freed_slot {
            Self::wake_waiting(cx);
        }
        freed_pixels
    }

    pub(super) fn schedule_collect(cx: &mut App) {
        Self::ensure(cx);
        if !std::mem::replace(&mut cx.global_mut::<Self>().collect_scheduled, true) {
            cx.defer(|cx| {
                cx.global_mut::<Self>().collect_scheduled = false;
                memory_allocator::collect();
            });
        }
    }

    pub(super) fn clear(window: &mut Window, cx: &mut App) {
        if cx.has_global::<Self>() {
            for window in cx.global_mut::<Self>().windows.values_mut() {
                window.nearby.clear();
            }
            let keys = cx.global::<Self>().entries.keys().cloned().collect();
            if Self::dispose(keys, cx, Some(window)) {
                Self::schedule_collect(cx);
            }
        }
    }
}

pub fn begin_image_cache_frame(window: &Window, visit: u64, scope: ImageClaimScope, cx: &mut App) {
    ImageCache::ensure(cx);
    #[cfg(target_os = "macos")]
    ImageCache::sample_gpu(window.frame_time(), cx);
    let id = window.window_handle().window_id();
    let claims = cx.global_mut::<ImageCache>().windows.entry(id).or_default();
    claims.fast = false;
    let bytes = Budget::viewport_bytes(window);
    let shrinking = bytes < claims.viewport_bytes;
    claims.viewport_bytes = bytes;
    let (previous, changed) = match claims.begin_frame(visit, scope) {
        ClaimChange::None if !shrinking => return,
        ClaimChange::None => (HashSet::new(), false),
        ClaimChange::NewVisit(previous) => (previous, true),
        ClaimChange::PreviousFrame(previous) => (previous, false),
    };
    window.defer(cx, move |window, cx| {
        let Some(claims) = cx.global::<ImageCache>().windows.get(&id) else {
            return;
        };
        let mut trim = shrinking || changed;
        for key in previous.difference(&claims.images) {
            trim = true;
            if let Some(image) = key.pixels(cx) {
                let _ = window.drop_image(image);
            }
        }
        if trim {
            ImageCache::trim(cx, Some(window), changed || claims.fast);
        }
    });
}

pub fn release_visit_images(visit: VisitKey, cx: &mut App) {
    let Some(cache) = cx.try_global::<ImageCache>() else {
        return;
    };
    let keys = cache
        .entries
        .iter()
        .filter(|&(key, entry)| {
            entry.last_visit == Some(visit)
                && !cache.windows.values().any(|claims| claims.images.contains(key))
                && !cx.is_read_without_view(entry.scene_read.entity_id())
        })
        .map(|(key, _)| key.clone())
        .collect();
    if ImageCache::dispose(keys, cx, None) {
        ImageCache::schedule_collect(cx);
    }
}

fn evict_lru<K>(mut entries: Vec<(Instant, usize, K)>, budget: usize) -> impl Iterator<Item = K> {
    let mut bytes = entries.iter().map(|(_, bytes, _)| bytes).sum::<usize>();
    if bytes > budget {
        entries.sort_unstable_by_key(|(used, _, _)| *used);
    }
    entries
        .into_iter()
        .take_while(move |(_, size, _)| {
            let over_budget = bytes > budget;
            bytes -= size;
            over_budget
        })
        .map(|(_, _, key)| key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_does_not_pin_old_display_sizes_for_the_entire_visit() {
        let mut window = WindowClaims::default();
        window.begin_frame(1, ImageClaimScope::Visit);
        let persistent = ImageKey::Cover(CoverVariant::Emote.source("emote"));
        window.images.insert(persistent.clone());
        for width in 1..200 {
            let size = super::super::cover_size(gpui_kit::px(width as f32), gpui_kit::px(80.), 2.);
            window
                .images
                .insert(ImageKey::Cover(CoverVariant::Contained(size).source("art")));
            let ClaimChange::PreviousFrame(old) = window.begin_frame(1, ImageClaimScope::Visit) else {
                panic!("expected obsolete sizes");
            };
            assert_eq!(old.len(), 1);
            assert_eq!(window.images.len(), 1);
            assert!(window.images.contains(&persistent));
        }
    }

    #[test]
    fn evicts_oldest_inactive_images_until_the_shared_budget_fits() {
        let old = Instant::now();
        let newer = old + Duration::from_secs(1);
        let newest = newer + Duration::from_secs(1);
        let entries = vec![(newest, 7, "thumbnail"), (old, 4, "cover"), (newer, 6, "avatar")];
        assert_eq!(evict_lru(entries, 10).collect::<Vec<_>>(), ["cover", "avatar"]);
    }

    #[test]
    fn claims_persist_across_frames_but_not_visits_or_windows() {
        let key = ImageKey::Cover(CoverVariant::Emote.source("shared"));
        let mut first = WindowClaims::default();
        let mut second = WindowClaims::default();
        first.begin_frame(2, ImageClaimScope::Visit);
        second.begin_frame(2, ImageClaimScope::Visit);
        first.images.insert(key.clone());
        second.images.insert(key.clone());
        assert!(matches!(first.begin_frame(2, ImageClaimScope::Visit), ClaimChange::None));
        assert!(first.images.contains(&key));
        assert!(matches!(
            first.begin_frame(3, ImageClaimScope::Visit),
            ClaimChange::NewVisit(_)
        ));
        assert!(!first.images.contains(&key));
        assert!(second.images.contains(&key));
    }

    #[test]
    fn scrolling_browse_routes_reclaim_old_covers_and_can_revisit_them() {
        let scope = ImageClaimScope::Frame;
        let mut claims = WindowClaims::default();
        let keys: Vec<_> = (0..4096)
            .map(|i| {
                ImageKey::Cover(
                    CoverVariant::Contained(app_core::CoverSize::VIDEO).source(&format!("cover-{i}")),
                )
            })
            .collect();
        for start in (0..=keys.len() - 16).step_by(8).chain([0]) {
            claims.begin_frame(1, scope);
            claims.images.extend(keys[start..start + 16].iter().cloned());
            assert_eq!(claims.images.len(), 16);
            assert!(claims.images.contains(&keys[start]));
        }
        assert!(!claims.images.contains(keys.last().unwrap()));
    }

    #[test]
    fn frame_claims_release_images_that_scroll_out_of_the_viewport() {
        let first = ImageKey::Cover(CoverVariant::Contained(app_core::CoverSize::VIDEO).source("first"));
        let second =
            ImageKey::Cover(CoverVariant::Contained(app_core::CoverSize::VIDEO).source("second"));
        let mut claims = WindowClaims::default();
        claims.begin_frame(3, ImageClaimScope::Frame);
        claims.images.extend([first.clone(), second.clone()]);

        let ClaimChange::PreviousFrame(previous) = claims.begin_frame(3, ImageClaimScope::Frame) else {
            panic!("expected claims from the preceding frame");
        };
        claims.images.insert(second.clone());
        assert!(previous.difference(&claims.images).eq([&first]));
        assert!(claims.images.contains(&second));
    }
}
