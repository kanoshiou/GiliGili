use std::{
    any::Any,
    time::{Duration, Instant},
};

use app_core::accounts::Purpose;
use gpui_kit::{App, EntityId, Global, Task, WindowId};

use crate::services::{CachePolicy, ReclaimCaches};
use crate::{accounts::AccountChanges, incognito::Incognito, navigation::VisitKey, watch_sync};

const RETENTION: Duration = Duration::from_secs(6);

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
    _reclaim: gpui_kit::Subscription,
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
        let reclaim = cx.observe_global::<ReclaimCaches>(|cx| Self::release_if(true, |_| true, cx));
        cx.set_global(Self { entry: None, reclaim_images, _reclaim: reclaim });
    }

    pub fn can_retain(cx: &App) -> bool {
        !CachePolicy::constrained(cx)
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
            cx.update(|cx| {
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

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};
    use gpui_kit::{AppContext, Entity, TestAppContext, TestDispatcher};
    use crate::services::CurrentSettings;
    use super::*;

    struct Visit(Entity<()>, Rc<Cell<usize>>);

    impl SuspendedVisit for Visit {
        fn entity_id(&self) -> EntityId {
            self.0.entity_id()
        }
        fn can_resume(&self, _: &App) -> bool {
            true
        }
        fn stop(self: Box<Self>, _: &mut App) {
            self.1.set(self.1.get() + 1);
        }
    }

    #[test]
    fn replacement_survives_old_timeout_and_resume_requires_same_scope() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let executor = app.executor();
        let cx = app.add_empty_window();
        let stops = Rc::new(Cell::new(0));
        let retain = |key, cx: &mut App| {
            let visit = Visit(cx.new(|_| ()), stops.clone());
            SuspendedPlayback::retain(key, visit, cx);
        };
        let key = cx.update(|window, cx| {
            cx.set_global(CurrentSettings(Default::default()));
            cx.set_global(Incognito::Off);
            watch_sync::init(cx);
            SuspendedPlayback::init(|_, _| {}, cx);
            let key = VisitKey::new(window, 1);
            retain(key, cx);
            key
        });
        cx.run_until_parked();
        executor.advance_clock(Duration::from_secs(3));
        cx.update(|_, cx| retain(key, cx));
        cx.run_until_parked();
        assert_eq!(stops.get(), 1);
        executor.advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| SuspendedPlayback::has_entry(cx)));
        executor.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| SuspendedPlayback::has_entry(cx)));
        assert_eq!(stops.get(), 2);
        cx.update(|_, cx| {
            retain(key, cx);
            assert!(SuspendedPlayback::take::<Visit>(key, cx).is_some());
            assert_eq!(stops.get(), 2);
            retain(key, cx);
            AccountChanges::notify(cx, Some(Purpose::Playback));
            assert!(SuspendedPlayback::take::<Visit>(key, cx).is_none());
            assert_eq!(stops.get(), 3);
            retain(key, cx);
            assert!(SuspendedPlayback::take::<Visit>(VisitKey { id: 2, ..key }, cx).is_none());
            assert_eq!(stops.get(), 4);
            retain(key, cx);
            cx.set_global(Incognito::Off.toggled());
            assert!(SuspendedPlayback::take::<Visit>(key, cx).is_none());
            assert_eq!(stops.get(), 5);
        });
    }
}
