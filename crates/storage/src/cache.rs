mod disk;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::SystemTime,
};

use app_core::{
    cache::{CacheStats, Key, Kind, ResponseCache},
    network::NetworkPrefs,
};

use self::disk::{Disk, Record};
pub(crate) use self::disk::{remove_directory, size as directory_size};

const MAX_HOT_BYTES: u64 = 64 * 1024 * 1024;
const ACCESS_BATCH: usize = 32;
const MAX_HOT_ENTRIES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Slot {
    Public(Key),
    Private(Key),
}

impl Slot {
    fn key(self) -> Key {
        match self {
            Self::Public(key) | Self::Private(key) => key,
        }
    }
}

struct Entry {
    size: u64,
    expires: SystemTime,
    accessed: u64,
    on_disk: bool,
}

struct State {
    entries: HashMap<Slot, Entry>,
    recency: BTreeMap<u64, Slot>,
    expirations: BTreeSet<(SystemTime, Slot)>,
    hot: BTreeMap<u64, Arc<[u8]>>,
    disk: Option<Disk>,
    disk_path: Option<PathBuf>,
    pending_accesses: HashMap<Key, u64>,
    stats: CacheStats,
    generation: u64,
    latest_access: u64,
    persist_enabled: bool,
    discard_on_open: bool,
}

impl State {
    fn new(max_bytes: u64) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeMap::new(),
            expirations: BTreeSet::new(),
            hot: BTreeMap::new(),
            disk: None,
            disk_path: None,
            pending_accesses: HashMap::new(),
            stats: CacheStats {
                image_bytes: 0,
                network_bytes: 0,
                memory_bytes: 0,
                disk_bytes: 0,
                max_bytes: max_bytes.min(NetworkPrefs::MAX_CACHE_BYTES),
            },
            generation: 0,
            latest_access: 0,
            persist_enabled: true,
            discard_on_open: false,
        }
    }

    fn attach(&mut self, disk: Disk, records: VecDeque<Record>) {
        let pending = self
            .hot
            .iter()
            .filter_map(|(&accessed, bytes)| {
                let slot = self.recency[&accessed];
                let Slot::Public(key) = slot else { return None };
                if key.kind != Kind::Image {
                    return None;
                }
                Some((key, Arc::clone(bytes), self.entries.get(&slot)?.expires))
            })
            .collect::<Vec<_>>();
        self.disk = Some(disk);
        if self.discard_on_open {
            self.clear_disk();
        } else {
            for record in records {
                let slot = Slot::Public(record.key);
                self.take(slot);
                let accessed = (self.latest_access + 1).max(record.last_accessed);
                self.latest_access = accessed;
                self.insert(slot, record.size, record.expires, accessed, true);
            }
        }
        if !self.persist_enabled {
            while self.total_bytes() > self.stats.max_bytes && self.evict_hot() {}
        }
        for (key, bytes, expires) in pending {
            self.store(self.generation, key, bytes, expires);
        }
        self.trim();
    }

    fn total_bytes(&self) -> u64 {
        self.stats.image_bytes + self.stats.network_bytes
    }

    fn kind_bytes(&mut self, kind: Kind) -> &mut u64 {
        match kind {
            Kind::Image => &mut self.stats.image_bytes,
            Kind::Network => &mut self.stats.network_bytes,
        }
    }

    fn slot(&self, key: Key) -> Slot {
        if self.persist_enabled {
            Slot::Public(key)
        } else {
            Slot::Private(key)
        }
    }

    fn next_access(&mut self) -> u64 {
        self.latest_access = (self.latest_access + 1).max(disk::timestamp(SystemTime::now()));
        self.latest_access
    }

    fn insert(&mut self, slot: Slot, size: u64, expires: SystemTime, accessed: u64, on_disk: bool) {
        self.entries.insert(slot, Entry { size, expires, accessed, on_disk });
        self.recency.insert(accessed, slot);
        self.expirations.insert((expires, slot));
        *self.kind_bytes(slot.key().kind) += size;
        if on_disk {
            self.stats.disk_bytes += size;
        }
    }

    fn take(&mut self, slot: Slot) -> Option<Entry> {
        let entry = self.entries.remove(&slot)?;
        self.recency.remove(&entry.accessed);
        self.expirations.remove(&(entry.expires, slot));
        self.drop_hot(entry.accessed);
        *self.kind_bytes(slot.key().kind) -= entry.size;
        if entry.on_disk {
            self.stats.disk_bytes -= entry.size;
            self.pending_accesses.remove(&slot.key());
        }
        Some(entry)
    }

    fn remove(&mut self, slot: Slot) {
        if self.take(slot).is_some_and(|entry| entry.on_disk)
            && let Some(disk) = &self.disk
            && let Err(error) = disk.remove(slot.key())
        {
            self.disk_failed("淘汰", error);
        }
    }

    fn drop_hot(&mut self, accessed: u64) {
        if let Some(bytes) = self.hot.remove(&accessed) {
            self.stats.memory_bytes -= bytes.len() as u64;
        }
    }

    fn evict_hot(&mut self) -> bool {
        let Some((&accessed, _)) = self.hot.first_key_value() else {
            return false;
        };
        let slot = self.recency[&accessed];
        if self.entries[&slot].on_disk {
            self.drop_hot(accessed);
        } else {
            self.take(slot);
        }
        true
    }

    fn add_hot(&mut self, slot: Slot, bytes: Arc<[u8]>) {
        let limit = self.stats.max_bytes.min(MAX_HOT_BYTES);
        let size = bytes.len() as u64;
        if size > limit {
            return;
        }
        while (self.stats.memory_bytes + size > limit || self.hot.len() >= MAX_HOT_ENTRIES)
            && self.evict_hot()
        {}
        self.stats.memory_bytes += size;
        self.hot.insert(self.entries[&slot].accessed, bytes);
    }

    fn touch(&mut self, slot: Slot) {
        let accessed = self.next_access();
        if let Some(entry) = self.entries.get_mut(&slot) {
            if let Some(bytes) = self.hot.remove(&entry.accessed) {
                self.hot.insert(accessed, bytes);
            }
            self.recency.remove(&entry.accessed);
            entry.accessed = accessed;
            self.recency.insert(accessed, slot);
            if entry.on_disk {
                self.pending_accesses.insert(slot.key(), accessed);
                if self.pending_accesses.len() >= ACCESS_BATCH {
                    self.flush_accesses();
                }
            }
        }
    }

    fn expire(&mut self, now: SystemTime) {
        while let Some(&(expires, slot)) = self.expirations.first() {
            if expires > now {
                break;
            }
            self.remove(slot);
        }
    }

    fn make_room(&mut self, size: u64) {
        while self.total_bytes() + size > self.stats.max_bytes {
            if self.persist_enabled {
                let Some((_, &slot)) = self.recency.first_key_value() else {
                    break;
                };
                self.remove(slot);
            } else if !self.evict_hot() {
                break;
            }
        }
    }

    fn trim(&mut self) {
        while self.total_bytes() > self.stats.max_bytes {
            let Some((_, &slot)) = self.recency.first_key_value() else {
                break;
            };
            self.remove(slot);
        }
        let hot_limit = self.stats.max_bytes.min(MAX_HOT_BYTES);
        while self.stats.memory_bytes > hot_limit && self.evict_hot() {}
    }

    fn flush_accesses(&mut self) {
        if let Some(disk) = &mut self.disk
            && let Err(error) = disk.touch(&self.pending_accesses)
        {
            self.disk_failed("更新访问时间", error);
        }
        self.pending_accesses.clear();
    }

    fn disk_failed(&mut self, operation: &str, error: io::Error) {
        report(operation, &error);
        self.disk = None;
        self.pending_accesses.clear();
        let mut cold = Vec::new();
        for (&slot, entry) in &mut self.entries {
            if !entry.on_disk {
                continue;
            }
            if self.hot.contains_key(&entry.accessed) {
                entry.on_disk = false;
            } else {
                cold.push(slot);
            }
        }
        for slot in cold {
            self.take(slot);
        }
        self.stats.disk_bytes = 0;
    }

    fn clear_disk(&mut self) {
        if let Some(disk) = &self.disk {
            match disk.clear() {
                Ok(()) => return,
                Err(error) => self.disk_failed("清空", error),
            }
        }
        if let Some(path) = &self.disk_path
            && let Err(error) = remove_directory(path)
        {
            report("清理磁盘文件", &error);
        }
    }

    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.discard_on_open = true;
        self.entries.clear();
        self.recency.clear();
        self.expirations.clear();
        self.hot.clear();
        self.pending_accesses.clear();
        self.stats.image_bytes = 0;
        self.stats.network_bytes = 0;
        self.stats.memory_bytes = 0;
        self.stats.disk_bytes = 0;
        self.clear_disk();
    }

    fn set_persist_enabled(&mut self, enabled: bool) {
        if self.persist_enabled != enabled {
            self.generation = self.generation.wrapping_add(1);
            self.persist_enabled = enabled;
            while self.evict_hot() {}
        }
    }

    fn lookup(&mut self, key: Key, now: SystemTime) -> Option<Arc<[u8]>> {
        let slot = self.slot(key);
        let entry = self.entries.get(&slot)?;
        if entry.expires <= now {
            self.remove(slot);
            return None;
        }
        if let Some(bytes) = self.hot.get(&entry.accessed) {
            let bytes = Arc::clone(bytes);
            self.touch(slot);
            return Some(bytes);
        }

        let disk = self.disk.as_ref()?;
        let bytes = match disk.get(key, entry.size) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                self.remove(slot);
                return None;
            }
            Err(error) => {
                self.disk_failed("读取", error);
                return None;
            }
        };
        self.add_hot(slot, Arc::clone(&bytes));
        self.touch(slot);
        Some(bytes)
    }

    fn store(&mut self, generation: u64, key: Key, bytes: Arc<[u8]>, expires: SystemTime) {
        let size = bytes.len() as u64;
        let now = SystemTime::now();
        if generation != self.generation || size == 0 || size > self.stats.max_bytes || expires <= now {
            return;
        }
        let can_persist = self.persist_enabled && key.kind == Kind::Image && self.disk.is_some();
        let hot_limit = self.stats.max_bytes.min(MAX_HOT_BYTES);
        if !can_persist
            && (size > hot_limit
                || (!self.persist_enabled && size + self.stats.disk_bytes > self.stats.max_bytes))
        {
            return;
        }
        if self.persist_enabled {
            self.expire(now);
        }
        let slot = self.slot(key);
        self.remove(slot);
        self.make_room(size);
        let accessed = self.next_access();
        let mut on_disk = false;
        if can_persist && let Some(disk) = &self.disk {
            let record = Record { key, size, expires, last_accessed: accessed };
            match disk.put(&record, &bytes) {
                Ok(()) => on_disk = true,
                Err(error) => self.disk_failed("写入", error),
            }
        }
        if size <= hot_limit || on_disk {
            self.insert(slot, size, expires, accessed, on_disk);
            if size <= hot_limit {
                self.add_hot(slot, bytes);
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.flush_accesses();
    }
}

#[derive(Clone)]
struct Cache(Arc<Mutex<State>>);

impl Cache {
    fn new(max_bytes: u64) -> Self {
        Self(Arc::new(Mutex::new(State::new(max_bytes))))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|error| {
            let mut state = error.into_inner();
            state.clear();
            self.0.clear_poison();
            state
        })
    }

    fn open(&self, path: &Path, max_bytes: u64) -> io::Result<()> {
        let disk = Disk::open(path, max_bytes.min(NetworkPrefs::MAX_CACHE_BYTES));
        let mut state = self.lock();
        state.disk_path = Some(path.to_path_buf());
        match disk {
            Ok((disk, records)) => {
                state.attach(disk, records);
                Ok(())
            }
            Err(error) => {
                if state.discard_on_open {
                    state.clear_disk();
                }
                Err(error)
            }
        }
    }
}

pub struct MemoryCache(Cache);

impl MemoryCache {
    pub fn new(max_bytes: u64) -> Self {
        Self(Cache::new(max_bytes))
    }
}

pub struct PersistentCache(Cache);

impl PersistentCache {
    pub fn open(path: &Path, max_bytes: u64) -> io::Result<Self> {
        let cache = Cache::new(max_bytes);
        cache.open(path, max_bytes)?;
        Ok(Self(cache))
    }

    pub fn open_or_memory(max_bytes: u64) -> Arc<dyn ResponseCache> {
        let cache = Cache::new(max_bytes);
        let pending = cache.clone();
        match thread::Builder::new().name("http-cache-open".into()).spawn(move || {
            let result = crate::paths::http_cache_dir()
                .map_err(io::Error::other)
                .and_then(|path| pending.open(&path, max_bytes));
            if let Err(error) = result {
                report("初始化", &error);
            }
        }) {
            Ok(_) => Arc::new(Self(cache)),
            Err(error) => {
                report("初始化", &error);
                Arc::new(MemoryCache(cache))
            }
        }
    }
}

impl ResponseCache for Cache {
    fn stats(&self) -> CacheStats {
        self.lock().stats
    }

    fn generation(&self) -> u64 {
        self.lock().generation
    }

    fn clear(&self) {
        self.lock().clear();
    }

    fn set_max_bytes(&self, max_bytes: u64) {
        let mut state = self.lock();
        state.stats.max_bytes = max_bytes.min(NetworkPrefs::MAX_CACHE_BYTES);
        if state.stats.max_bytes == 0 {
            state.clear();
        } else {
            state.trim();
        }
    }

    fn set_persist_enabled(&self, enabled: bool) {
        self.lock().set_persist_enabled(enabled);
    }

    fn lookup(&self, key: Key) -> (u64, Option<Arc<[u8]>>) {
        let mut state = self.lock();
        (state.generation, state.lookup(key, SystemTime::now()))
    }

    fn store(&self, generation: u64, key: Key, bytes: Arc<[u8]>, expires: SystemTime) {
        self.lock().store(generation, key, bytes, expires);
    }
}

impl ResponseCache for MemoryCache {
    fn stats(&self) -> CacheStats {
        self.0.stats()
    }

    fn generation(&self) -> u64 {
        self.0.generation()
    }

    fn clear(&self) {
        self.0.clear();
    }

    fn set_max_bytes(&self, max_bytes: u64) {
        self.0.set_max_bytes(max_bytes);
    }

    fn set_persist_enabled(&self, enabled: bool) {
        self.0.set_persist_enabled(enabled);
    }

    fn lookup(&self, key: Key) -> (u64, Option<Arc<[u8]>>) {
        self.0.lookup(key)
    }

    fn store(&self, generation: u64, key: Key, bytes: Arc<[u8]>, expires: SystemTime) {
        self.0.store(generation, key, bytes, expires);
    }
}

impl ResponseCache for PersistentCache {
    fn release_disk_backed(&self) {
        let mut state = self.0.lock();
        let State { entries, recency, hot, stats, .. } = &mut *state;
        hot.retain(|accessed, bytes| {
            if entries[&recency[accessed]].on_disk {
                stats.memory_bytes -= bytes.len() as u64;
                return false;
            }
            true
        });
    }

    fn stats(&self) -> CacheStats {
        self.0.stats()
    }

    fn generation(&self) -> u64 {
        self.0.generation()
    }

    fn clear(&self) {
        self.0.clear();
    }

    fn set_max_bytes(&self, max_bytes: u64) {
        self.0.set_max_bytes(max_bytes);
    }

    fn set_persist_enabled(&self, enabled: bool) {
        self.0.set_persist_enabled(enabled);
    }

    fn lookup(&self, key: Key) -> (u64, Option<Arc<[u8]>>) {
        self.0.lookup(key)
    }

    fn store(&self, generation: u64, key: Key, bytes: Arc<[u8]>, expires: SystemTime) {
        self.0.store(generation, key, bytes, expires);
    }
}

fn report(operation: &str, error: &io::Error) {
    let sqlite = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<rusqlite::Error>())
        .and_then(rusqlite::Error::sqlite_error_code);
    let detail = match sqlite {
        Some(code) => format!("SQLite {code:?}"),
        None => format!("{:?}", error.kind()),
    };
    crate::error_log::record(&format!("HTTP 缓存{operation}失败，使用内存缓存"), &detail);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Barrier, time::Duration};

    fn image(id: u8) -> Key {
        Key::new(Kind::Image, [id; 32])
    }

    fn network() -> Key {
        Key::new(Kind::Network, [1; 32])
    }

    fn expiry() -> SystemTime {
        SystemTime::now() + Duration::from_secs(60)
    }

    fn store(cache: &dyn ResponseCache, key: Key, bytes: &[u8]) {
        cache.store(cache.generation(), key, Arc::from(bytes), expiry());
    }

    fn blob(cache: &PersistentCache, key: Key) -> std::path::PathBuf {
        cache.0.lock().disk.as_ref().unwrap().path(key)
    }

    #[test]
    fn hot_hits_share_the_response_and_update_eviction_order() {
        let cache = MemoryCache::new(8);
        let bytes = Arc::<[u8]>::from(b"abcd".as_slice());
        cache.store(cache.generation(), image(1), bytes.clone(), expiry());
        store(&cache, image(2), b"efgh");
        assert!(Arc::ptr_eq(&cache.lookup(image(1)).1.unwrap(), &bytes));
        store(&cache, image(3), b"ijkl");
        assert!(cache.lookup(image(2)).1.is_none());
        assert!(Arc::ptr_eq(&cache.lookup(image(1)).1.unwrap(), &bytes));
    }

    #[test]
    fn disk_reads_batch_distinct_accesses_and_flush_the_tail_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 128).unwrap();
        for id in 0..ACCESS_BATCH as u8 {
            store(&cache, image(id), b"x");
        }
        drop(cache);
        let cache = PersistentCache::open(dir.path(), 128).unwrap();
        for id in 0..ACCESS_BATCH as u8 {
            assert!(cache.lookup(image(id)).1.is_some());
            assert_eq!(cache.0.lock().pending_accesses.len(), (id as usize + 1) % ACCESS_BATCH);
        }
        cache.lookup(image(0));
        cache.lookup(image(0));
        assert_eq!(cache.0.lock().pending_accesses.len(), 1);
        drop(cache);
        let cache = PersistentCache::open(dir.path(), 1).unwrap();
        assert!(cache.lookup(image(0)).1.is_some());
    }

    #[test]
    fn releasing_disk_backed_images_keeps_the_index_and_memory_only_responses() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"picture");
        store(&cache, network(), b"network");
        let generation = cache.generation();
        cache.release_disk_backed();
        assert_eq!(cache.generation(), generation);
        assert_eq!(cache.stats().disk_bytes, 7);
        assert_eq!(cache.stats().memory_bytes, 7);
        assert_eq!(cache.lookup(network()).1.as_deref(), Some(b"network".as_slice()));
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"picture".as_slice()));
        assert_eq!(cache.stats().memory_bytes, 14);
    }

    #[test]
    fn images_survive_reopen_and_fill_the_hot_cache_but_network_responses_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"picture");
        store(&cache, network(), b"network");
        assert_eq!(cache.stats().disk_bytes, 7);
        assert_eq!(cache.stats().memory_bytes, 14);
        assert_eq!(cache.stats().image_bytes + cache.stats().network_bytes, 14);
        drop(cache);

        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert_eq!(cache.stats().disk_bytes, 7);
        assert_eq!(cache.stats().memory_bytes, 0);
        assert!(cache.lookup(network()).1.is_none());
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"picture".as_slice()));
        assert_eq!(cache.stats().memory_bytes, 7);
        assert_eq!(cache.stats().image_bytes, 7);
    }

    #[test]
    fn startup_removes_expired_entries_and_orphan_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"expired");
        store(&cache, image(2), b"valid");
        let expired = blob(&cache, image(1));
        let orphan = expired.with_file_name("orphan");
        fs::write(&orphan, b"orphan").unwrap();
        drop(cache);
        let index = rusqlite::Connection::open(dir.path().join("index.sqlite3")).unwrap();
        index
            .execute("UPDATE entries SET expires_at = 1 WHERE key = ?1", [image(1).digest()])
            .unwrap();
        drop(index);

        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert!(cache.lookup(image(1)).1.is_none());
        assert!(cache.lookup(image(2)).1.is_some());
        assert_eq!(cache.stats().disk_bytes, 5);
        assert!(!expired.exists());
        assert!(!orphan.exists());
    }

    #[test]
    fn lookup_removes_an_expired_disk_entry_and_rejects_expired_stores() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        let expired = blob(&cache, image(1));
        let expires = expiry();
        cache.store(cache.generation(), image(1), Arc::from(b"picture".as_slice()), expires);
        assert!(cache.0.lock().lookup(image(1), expires).is_none());
        assert!(!expired.exists());
        cache.store(
            cache.generation(),
            image(2),
            Arc::from(b"expired".as_slice()),
            SystemTime::UNIX_EPOCH,
        );
        assert_eq!(cache.stats().disk_bytes, 0);
        assert_eq!(cache.stats().memory_bytes, 0);
    }

    #[test]
    fn disk_lru_respects_hot_accesses_and_shrinking_removes_blobs_and_hot_copies() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 8).unwrap();
        store(&cache, image(1), b"aaaa");
        store(&cache, image(2), b"bbbb");
        cache.lookup(image(1));
        store(&cache, image(3), b"cccc");
        assert!(!blob(&cache, image(2)).exists());
        assert!(cache.lookup(image(2)).1.is_none());
        assert_eq!(cache.stats().disk_bytes, 8);
        assert_eq!(cache.stats().image_bytes, 8);

        cache.lookup(image(1));
        cache.set_max_bytes(4);
        assert!(!blob(&cache, image(3)).exists());
        assert!(cache.lookup(image(3)).1.is_none());
        assert!(cache.lookup(image(1)).1.is_some());
        assert_eq!(
            cache.stats(),
            CacheStats {
                image_bytes: 4,
                network_bytes: 0,
                memory_bytes: 4,
                disk_bytes: 4,
                max_bytes: 4
            }
        );
    }

    #[test]
    fn startup_lru_uses_access_order_from_the_previous_process() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 8).unwrap();
        store(&cache, image(1), b"aaaa");
        store(&cache, image(2), b"bbbb");
        cache.lookup(image(1));
        let evicted = blob(&cache, image(2));
        drop(cache);

        let cache = PersistentCache::open(dir.path(), 4).unwrap();
        assert!(!evicted.exists());
        assert!(cache.lookup(image(1)).1.is_some());
        assert_eq!(cache.stats().disk_bytes, 4);
    }

    #[test]
    fn concurrent_clear_invalidates_requests_that_already_missed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(2), b"old");
        let ready = Barrier::new(2);
        let cleared = Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                let (generation, hit) = cache.lookup(image(1));
                assert!(hit.is_none());
                ready.wait();
                cleared.wait();
                cache.store(generation, image(1), Arc::from(b"stale".as_slice()), expiry());
            });
            ready.wait();
            cache.clear();
            cleared.wait();
        });
        assert_eq!(cache.stats().disk_bytes, 0);
        assert!(cache.lookup(image(1)).1.is_none());
        assert!(!blob(&cache, image(2)).exists());
        drop(cache);
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert!(cache.lookup(image(1)).1.is_none());
        assert!(cache.lookup(image(2)).1.is_none());
    }

    #[test]
    fn clear_during_initialization_cannot_resurrect_old_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let previous = PersistentCache::open(dir.path(), 32).unwrap();
        store(&previous, image(1), b"old");
        let path = blob(&previous, image(1));
        drop(previous);
        let pending = Cache::new(32);
        let (disk, records) = Disk::open(dir.path(), 32).unwrap();
        pending.clear();
        pending.lock().attach(disk, records);
        assert!(!path.exists());
        assert!(pending.lookup(image(1)).1.is_none());
        assert_eq!(pending.stats().disk_bytes, 0);
    }

    #[test]
    fn public_images_fetched_during_initialization_are_persisted_once_disk_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let pending = Cache::new(32);
        store(&pending, image(1), b"image");
        store(&pending, network(), b"network");
        pending.open(dir.path(), 32).unwrap();
        assert_eq!(pending.stats().disk_bytes, 5);
        drop(pending);
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert!(cache.lookup(image(1)).1.is_some());
        assert!(cache.lookup(network()).1.is_none());
    }

    #[test]
    fn zero_disables_both_tiers_and_invalidates_writes_even_after_reenabling() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"image");
        store(&cache, network(), b"network");
        let stale = cache.generation();
        let path = blob(&cache, image(1));
        cache.set_max_bytes(0);
        assert!(!path.exists());
        store(&cache, image(2), b"disabled");
        store(&cache, network(), b"disabled");
        assert_eq!(
            cache.stats(),
            CacheStats {
                image_bytes: 0,
                network_bytes: 0,
                memory_bytes: 0,
                disk_bytes: 0,
                max_bytes: 0
            }
        );
        cache.set_max_bytes(32);
        cache.store(stale, image(1), Arc::from(b"stale".as_slice()), expiry());
        assert!(cache.lookup(image(1)).1.is_none());
        store(&cache, image(1), b"fresh");
        assert!(path.is_file());
    }

    #[test]
    fn incognito_writes_are_memory_only_and_isolated_across_mode_switches() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"public");
        let public_request = cache.generation();
        cache.set_persist_enabled(false);
        assert!(cache.lookup(image(1)).1.is_none());
        cache.store(public_request, image(3), Arc::from(b"stale".as_slice()), expiry());
        assert!(cache.lookup(image(3)).1.is_none());
        let private_request = cache.generation();
        store(&cache, image(1), b"private");
        store(&cache, image(2), b"private");
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"private".as_slice()));
        assert_eq!(cache.stats().memory_bytes, 14);
        assert_eq!(cache.stats().disk_bytes, 6);
        assert!(!blob(&cache, image(2)).exists());

        cache.set_persist_enabled(true);
        cache.store(private_request, image(2), Arc::from(b"late private".as_slice()), expiry());
        assert!(cache.lookup(image(2)).1.is_none());
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"public".as_slice()));
        drop(cache);
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"public".as_slice()));
        assert!(cache.lookup(image(2)).1.is_none());
    }

    #[test]
    fn missing_blobs_are_removed_and_can_be_refetched() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"picture");
        store(&cache, image(2), b"picture");
        let missing_on_open = blob(&cache, image(1));
        let missing_on_read = blob(&cache, image(2));
        drop(cache);
        fs::remove_file(missing_on_open).unwrap();

        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert!(cache.lookup(image(1)).1.is_none());
        assert_eq!(cache.stats().disk_bytes, 7);
        fs::remove_file(missing_on_read).unwrap();
        assert!(cache.lookup(image(2)).1.is_none());
        assert_eq!(cache.stats().disk_bytes, 0);
        store(&cache, image(2), b"refetched");
        assert_eq!(cache.lookup(image(2)).1.as_deref(), Some(b"refetched".as_slice()));
    }

    #[test]
    fn corrupt_index_is_rebuilt_without_retaining_orphan_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        store(&cache, image(1), b"picture");
        let orphan = blob(&cache, image(1));
        drop(cache);
        fs::write(dir.path().join("index.sqlite3"), b"not a database").unwrap();

        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert_eq!(cache.stats().disk_bytes, 0);
        assert!(cache.lookup(image(1)).1.is_none());
        assert!(!orphan.exists());
        store(&cache, image(2), b"fresh");
        drop(cache);
        let cache = PersistentCache::open(dir.path(), 32).unwrap();
        assert!(cache.lookup(image(2)).1.is_some());
    }

    #[test]
    fn poisoned_memory_cache_resets_and_rejects_in_flight_writes() {
        let cache = MemoryCache::new(16);
        store(&cache, image(1), b"image");
        store(&cache, network(), b"network");
        let generation = cache.generation();

        assert!(
            std::panic::catch_unwind(|| {
                let _guard = cache.0.0.lock().unwrap();
                panic!("poison cache state");
            })
            .is_err()
        );

        cache.store(generation, network(), Arc::from(b"stale".as_slice()), expiry());
        assert_eq!(cache.stats().memory_bytes, 0);
        assert!(cache.lookup(image(1)).1.is_none());
        assert!(cache.lookup(network()).1.is_none());
        store(&cache, network(), b"fresh");
        assert_eq!(cache.lookup(network()).1.as_deref(), Some(b"fresh".as_slice()));
    }

    #[test]
    fn memory_cache_evicts_across_kinds() {
        let cache = MemoryCache::new(8);
        store(&cache, image(1), b"image");
        store(&cache, network(), b"network");
        assert_eq!(cache.stats().image_bytes, 0);
        assert_eq!(cache.stats().network_bytes, 7);
        assert!(cache.lookup(image(1)).1.is_none());
    }

    #[test]
    fn unavailable_disk_does_not_disable_the_memory_cache() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cache = Cache::new(16);
        assert!(cache.open(file.path(), 16).is_err());
        store(&cache, image(1), b"picture");
        assert_eq!(cache.lookup(image(1)).1.as_deref(), Some(b"picture".as_slice()));
        assert_eq!(cache.stats().memory_bytes, 7);
        assert_eq!(cache.stats().disk_bytes, 0);
    }

    #[test]
    fn saved_limits_remain_unchanged_while_missing_values_use_the_new_default() {
        let old = serde_json::from_str::<NetworkPrefs>(r#"{"cache_max_bytes":67108864}"#).unwrap();
        let missing = serde_json::from_str::<NetworkPrefs>("{}").unwrap();
        assert_eq!(old.cache_max_bytes, 64 * 1024 * 1024);
        assert_eq!(missing.cache_max_bytes, 256 * 1024 * 1024);
    }
}
