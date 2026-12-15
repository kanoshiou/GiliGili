use std::num::NonZeroU32;

use app_core::{RequestError, pgc_browse::FollowChange, snapshots::SnapshotLookup};
use gpui_kit::{App, Global, Task};

use crate::services::application;

#[cfg(feature = "test-support")]
pub mod fixtures;

pub use app_core::snapshots::SnapshotLoad as LoadMode;

pub struct FollowSnapshotChanged {
    pub change: FollowChange,
    pub revision: u64,
}

impl Global for FollowSnapshotChanged {}

pub fn publish_follow_change(cx: &mut App, change: FollowChange, snapshot_revision: u64) {
    let api = application(cx);
    change.write_through(api.snapshots(), snapshot_revision);
    cx.set_global(FollowSnapshotChanged { change, revision: snapshot_revision });
}

pub struct SnapshotRead<T> {
    pub read: Read<T>,
    refresh: Option<Task<()>>,
}

impl<T> Default for SnapshotRead<T> {
    fn default() -> Self {
        Self { read: Read::Idle, refresh: None }
    }
}

impl<T> SnapshotRead<T> {
    pub fn ready(&self) -> Option<&T> {
        match &self.read {
            Read::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn begin<V>(
        &mut self,
        mode: LoadMode,
        lookup: impl FnOnce() -> SnapshotLookup<V>,
        hydrate: impl FnOnce(V) -> T,
    ) -> (bool, bool) {
        if self.refresh.is_some() || matches!(self.read, Read::Loading { .. }) {
            return (false, false);
        }
        let (value, fetch) = mode.plan(lookup);
        let cached = value.filter(|_| self.ready().is_none());
        let hydrated = cached.is_some();
        if let Some(value) = cached {
            self.read = Read::Ready(hydrate(value));
        }
        (hydrated, fetch)
    }

    pub fn cancel(&mut self) {
        self.refresh = None;
        if matches!(self.read, Read::Loading { .. }) {
            self.read = Read::Idle;
        }
    }

    pub fn track(&mut self, task: Task<()>) -> bool {
        if self.ready().is_some() {
            self.refresh = Some(task);
            false
        } else {
            self.read = Read::Loading { _task: task };
            true
        }
    }
}

impl<T: PartialEq> SnapshotRead<T> {
    pub fn finish(&mut self, result: Result<T, RequestError>) -> bool {
        self.refresh = None;
        match result {
            Ok(value) if self.ready() == Some(&value) => false,
            Err(_) if self.ready().is_some() => false,
            result => {
                self.read = result.into();
                true
            }
        }
    }
}

pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(RequestError),
}

impl<T> From<Result<T, RequestError>> for Load<T> {
    fn from(result: Result<T, RequestError>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) => Self::Failed(error),
        }
    }
}

pub enum Read<T> {
    Idle,
    Loading { _task: Task<()> },
    Ready(T),
    Failed(RequestError),
}

impl<T> Default for Read<T> {
    fn default() -> Self {
        Self::Idle
    }
}

impl<T> From<Result<T, RequestError>> for Read<T> {
    fn from(result: Result<T, RequestError>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) => Self::Failed(error),
        }
    }
}

pub enum AppendPage {
    Available(NonZeroU32),
    Loading { _task: Task<()> },
    Failed { page: NonZeroU32, error: RequestError },
    LoginRequired,
    Finished,
}

impl Default for AppendPage {
    fn default() -> Self {
        Self::Available(NonZeroU32::MIN)
    }
}

impl AppendPage {
    pub fn available(&self) -> Option<NonZeroU32> {
        match self {
            Self::Available(page) => Some(*page),
            _ => None,
        }
    }

    pub fn page_to_load(&self) -> Option<NonZeroU32> {
        match self {
            Self::Failed { page, .. } => Some(*page),
            _ => self.available(),
        }
    }

    pub fn after(page: NonZeroU32, has_next: bool) -> Self {
        page.checked_add(1)
            .filter(|_| has_next)
            .map_or(Self::Finished, Self::Available)
    }
}
