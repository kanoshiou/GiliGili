use std::{
    any::Any,
    time::{Duration, Instant},
};

use app_core::accounts::Purpose;
use gpui_kit::{App, EntityId, Global, Task, WindowId};

use crate::services::MemoryPressure;
use crate::{accounts::AccountChanges, incognito::Incognito, navigation::VisitKey, watch_sync};

const RETENTION: Duration = Duration::from_secs(28);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ResumeScope {
    playback: u64,
    history: u64,
    sync: Option<watch_sync::Scope>,
    private: bool,
}

impl ResumeScope {
    pub fn read(cx: &App) -> Self {
        Self {
            playback: AccountChanges::revision(cx, Purpose::Playback),
            history: AccountChanges::revision(cx, Purpose::History),
            sync: watch_sync::scope(cx),
            private: cx.global::<Incognito>().is_enabled(),
        }
    }
}

pub trait SuspendedVisit: Any {
    fn entity_id(&self) -> EntityId;
    fn can_resume(&self, cx: &App) -> bool;
    fn stop(self: Box<Self>, cx: &mut App);
}

pub struct SuspendedPlayback {
    entry: Option<Entry>,
    reclaim_images: fn(VisitKey, &mut App),
    _pressure: gpui_kit::Subscription,
}

struct Entry {
    key: VisitKey,
    visit: Box<dyn SuspendedVisit>,
    deadline: Instant,
    scope: ResumeScope,
    _expiry: Task<()>,
}

impl Global for SuspendedPlayback {}

impl Entry {
    fn release(self, reclaim: bool, cx: &mut App) {
        let reclaim_images = cx.global::<SuspendedPlayback>().reclaim_images;
        self.visit.stop(cx);
        if reclaim {
            reclaim_images(self.key, cx);
        }
    }
}

impl SuspendedPlayback {
    pub fn init(reclaim_images: fn(VisitKey, &mut App), cx: &mut App) {
        let pressure = cx.observe_global::<MemoryPressure>(|cx| {
            if MemoryPressure::elevated(cx) {
                Self::release_if(true, |_| true, cx);
            }
        });
        cx.set_global(Self { entry: None, reclaim_images, _pressure: pressure });
    }

    pub fn can_retain(cx: &App) -> bool {
        !MemoryPressure::elevated(cx)
    }

    pub fn has_entry(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|state| state.entry.is_some())
    }

    pub fn retain(key: VisitKey, visit: impl SuspendedVisit, cx: &mut App) {
        Self::release(cx);
        let deadline = Instant::now() + RETENTION;
        let expiry = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = cx.update(|cx| {
                Self::release_if(true, |entry| entry.key == key && entry.deadline == deadline, cx)
            });
        });
        let scope = ResumeScope::read(cx);
        cx.global_mut::<Self>().entry = Some(Entry {
            key,
            visit: Box::new(visit),
            deadline,
            scope,
            _expiry: expiry,
        });
    }

    pub fn take<T: SuspendedVisit>(key: VisitKey, cx: &mut App) -> Option<T> {
        let entry = Self::take_if(|_| true, cx)?;
        if entry.key == key
            && Instant::now() < entry.deadline
            && entry.scope == ResumeScope::read(cx)
            && (entry.visit.as_ref() as &dyn Any).is::<T>()
            && entry.visit.can_resume(cx)
        {
            let visit: Box<dyn Any> = entry.visit;
            visit.downcast::<T>().ok().map(|visit| *visit)
        } else {
            let reclaim = Instant::now() >= entry.deadline;
            entry.release(reclaim, cx);
            None
        }
    }

    pub fn release(cx: &mut App) {
        Self::release_if(false, |_| true, cx);
    }

    pub fn release_for_window(window: WindowId, cx: &mut App) {
        Self::release_if(true, |entry| entry.key.window == window, cx);
    }

    pub fn release_for_account_change(cx: &mut App) {
        let scope = ResumeScope::read(cx);
        Self::release_if(true, |entry| entry.scope != scope, cx);
    }

    pub fn forget(view: EntityId, cx: &mut App) {
        Self::take_if(|entry| entry.visit.entity_id() == view, cx);
    }

    fn release_if(reclaim: bool, predicate: impl FnOnce(&Entry) -> bool, cx: &mut App) {
        if let Some(entry) = Self::take_if(predicate, cx) {
            entry.release(reclaim, cx);
        }
    }

    fn take_if(predicate: impl FnOnce(&Entry) -> bool, cx: &mut App) -> Option<Entry> {
        cx.try_global::<Self>()?
            .entry
            .as_ref()
            .filter(|entry| predicate(entry))?;
        cx.global_mut::<Self>().entry.take()
    }
}
