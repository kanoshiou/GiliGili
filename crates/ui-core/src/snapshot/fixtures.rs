use std::{collections::HashMap, num::NonZeroU64, sync::Mutex, time::Duration};

use app_core::snapshots::{
    SnapshotLookup, SnapshotPolicy, SnapshotScope, SnapshotStats, SnapshotStore, SnapshotWrite,
};

type Entries = HashMap<(SnapshotScope, String, u32), Vec<u8>>;

#[derive(Default)]
pub struct Snapshots {
    entries: Mutex<Entries>,
    stale: bool,
}

impl Snapshots {
    pub fn stale() -> Self {
        Self { stale: true, ..Self::default() }
    }

    #[expect(clippy::expect_used, reason = "a poisoned fixture represents a failed test")]
    fn entries(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.entries.lock().expect("snapshot fixture was poisoned")
    }
}

impl SnapshotStore for Snapshots {
    fn read(
        &self,
        scope: SnapshotScope,
        key: &str,
        schema: u32,
        _: SnapshotPolicy,
    ) -> SnapshotLookup<Vec<u8>> {
        match self.entries().get(&(scope, key.to_owned(), schema)).cloned() {
            Some(value) if self.stale => SnapshotLookup::Stale(value),
            Some(value) => SnapshotLookup::Fresh(value),
            None => SnapshotLookup::Miss,
        }
    }

    fn write(
        &self,
        scope: SnapshotScope,
        key: &str,
        schema: u32,
        bytes: &[u8],
        _: Duration,
    ) -> SnapshotWrite {
        let mut entries = self.entries();
        let entry = entries.entry((scope, key.to_owned(), schema)).or_default();
        if entry == bytes {
            SnapshotWrite::Unchanged
        } else {
            *entry = bytes.to_vec();
            SnapshotWrite::Updated
        }
    }

    fn remove_entry(&self, scope: SnapshotScope, key: &str) {
        self.entries()
            .retain(|(owner, name, _), _| *owner != scope || name != key);
    }

    fn remove_account(&self, _: NonZeroU64) {}
    fn clear(&self) {}
    fn stats(&self) -> SnapshotStats {
        SnapshotStats::default()
    }
    fn set_persist_enabled(&self, _: bool) {}
    fn revision(&self) -> u64 {
        0
    }
}
