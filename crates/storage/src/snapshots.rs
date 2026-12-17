use std::{
    fs, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

use app_core::snapshots::{
    SnapshotLookup, SnapshotPolicy, SnapshotScope, SnapshotStats, SnapshotStore, SnapshotWrite,
    fingerprint,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const FILENAME: &str = "page-snapshots.sqlite";
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const BUSY_TIMEOUT: Duration = Duration::from_millis(25);

pub(crate) fn files(directory: &Path) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|suffix| directory.join(format!("{FILENAME}{suffix}")))
}

pub(crate) fn remove_files(directory: &Path) -> io::Result<()> {
    let mut failure = None;
    for file in files(directory) {
        if let Err(error) = fs::remove_file(file)
            && error.kind() != io::ErrorKind::NotFound
        {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

pub struct PageSnapshots {
    state: Mutex<State>,
    max_bytes: u64,
    clock: Box<dyn Fn() -> Duration + Send + Sync>,
}

struct State {
    path: Option<PathBuf>,
    connection: Option<Connection>,
    initialized: bool,
    enabled: bool,
    revision: u64,
}

impl State {
    fn connect(&mut self, create: bool) -> Option<&mut Connection> {
        if !self.initialized && (create || self.path.as_ref().is_some_and(|path| path.is_file())) {
            self.initialized = true;
            self.connection = self
                .path
                .as_deref()
                .and_then(|path| {
                    fs::create_dir_all(path.parent()?).ok()?;
                    initialize(Connection::open(path).ok()?, true).ok()
                })
                .or_else(|| initialize(Connection::open_in_memory().ok()?, false).ok());
        }
        self.connection.as_mut()
    }
}

fn initialize(connection: Connection, persistent: bool) -> rusqlite::Result<Connection> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA secure_delete = ON;")?;
    if persistent {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    }
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS page_snapshots (
            scope TEXT NOT NULL,
            cache_key TEXT NOT NULL,
            schema_version INTEGER NOT NULL,
            fingerprint BLOB NOT NULL,
            payload BLOB NOT NULL,
            size_bytes INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            last_accessed INTEGER NOT NULL,
            PRIMARY KEY (scope, cache_key)
        );
        CREATE INDEX IF NOT EXISTS page_snapshots_expiry ON page_snapshots(expires_at);
        CREATE INDEX IF NOT EXISTS page_snapshots_lru ON page_snapshots(last_accessed);",
    )?;
    Ok(connection)
}

impl PageSnapshots {
    pub fn open_or_memory() -> Self {
        Self::new(
            crate::paths::cache_dir().ok().map(|dir| dir.join(FILENAME)),
            MAX_BYTES,
            || SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default(),
        )
    }

    fn new(
        path: Option<PathBuf>,
        max_bytes: u64,
        clock: impl Fn() -> Duration + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                path,
                connection: None,
                initialized: false,
                enabled: true,
                revision: 0,
            }),
            max_bytes,
            clock: Box::new(clock),
        }
    }

    fn now(&self) -> i64 {
        timestamp((self.clock)())
    }

    fn read_entry(
        &self,
        connection: &Connection,
        scope: &str,
        key: &str,
        schema_version: u32,
        policy: SnapshotPolicy,
    ) -> rusqlite::Result<SnapshotLookup<Vec<u8>>> {
        let now = self.now();
        let Some((version, hash, payload, updated, expires)) = connection
            .query_row(
                "SELECT schema_version, fingerprint, payload, updated_at, expires_at
             FROM page_snapshots WHERE scope = ?1 AND cache_key = ?2",
                params![scope, key],
                |row| {
                    Ok((
                        row.get::<_, u32>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(SnapshotLookup::Miss);
        };
        let lookup = if now >= expires || version != schema_version || hash != fingerprint(&payload) {
            SnapshotLookup::Miss
        } else {
            policy.classify(Duration::from_nanos(now.saturating_sub(updated).max(0) as u64), payload)
        };
        let matching = params![scope, key, updated, hash, version];
        if matches!(lookup, SnapshotLookup::Miss) {
            connection.execute(
                "DELETE FROM page_snapshots WHERE scope = ?1 AND cache_key = ?2
                 AND updated_at = ?3 AND fingerprint = ?4 AND schema_version = ?5",
                matching,
            )?;
        } else {
            let _ = connection.execute(
                "UPDATE page_snapshots SET last_accessed = MAX(last_accessed, ?6)
                 WHERE scope = ?1 AND cache_key = ?2 AND updated_at = ?3
                 AND fingerprint = ?4 AND schema_version = ?5",
                params![scope, key, updated, hash, version, now],
            );
        }
        Ok(lookup)
    }

    fn write_entry(
        &self,
        connection: &mut Connection,
        scope: &str,
        key: &str,
        version: u32,
        payload: &[u8],
        max_stale: Duration,
    ) -> rusqlite::Result<SnapshotWrite> {
        let size = payload.len() as u64;
        if size > self.max_bytes || max_stale.is_zero() {
            connection.execute(
                "DELETE FROM page_snapshots WHERE scope = ?1 AND cache_key = ?2",
                params![scope, key],
            )?;
            return Ok(SnapshotWrite::Skipped);
        }
        let now = self.now();
        let expires = now.saturating_add(timestamp(max_stale));
        let hash = fingerprint(payload);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&transaction, now)?;
        let unchanged = transaction.execute(
            "UPDATE page_snapshots SET updated_at = ?5, expires_at = ?6, last_accessed = ?5
             WHERE scope = ?1 AND cache_key = ?2 AND schema_version = ?3 AND fingerprint = ?4",
            params![scope, key, version, &hash[..], now, expires],
        )? != 0;
        if !unchanged {
            transaction.execute(
                "INSERT INTO page_snapshots
                 (scope, cache_key, schema_version, fingerprint, payload, size_bytes, updated_at, expires_at, last_accessed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?7)
                 ON CONFLICT (scope, cache_key) DO UPDATE SET
                    schema_version = excluded.schema_version, fingerprint = excluded.fingerprint,
                    payload = excluded.payload, size_bytes = excluded.size_bytes,
                    updated_at = excluded.updated_at, expires_at = excluded.expires_at,
                    last_accessed = excluded.last_accessed",
                params![scope, key, version, &hash[..], payload, size, now, expires],
            )?;
            transaction.execute(
                "DELETE FROM page_snapshots WHERE rowid IN (
                    SELECT rowid FROM (
                        SELECT rowid, SUM(size_bytes) OVER (
                            ORDER BY last_accessed DESC, rowid DESC ROWS UNBOUNDED PRECEDING
                        ) AS retained_bytes
                        FROM page_snapshots
                    ) WHERE retained_bytes > ?1
                )",
                [self.max_bytes],
            )?;
        }
        transaction.commit()?;
        Ok(if unchanged {
            SnapshotWrite::Unchanged
        } else {
            SnapshotWrite::Updated
        })
    }

    fn put(
        &self,
        revision: Option<u64>,
        scope: SnapshotScope,
        key: &str,
        version: u32,
        bytes: &[u8],
        max_stale: Duration,
    ) -> SnapshotWrite {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.enabled || revision.is_some_and(|revision| state.revision != revision) {
            return SnapshotWrite::Skipped;
        }
        state
            .connect(true)
            .and_then(|connection| {
                self.write_entry(connection, &scope_name(scope), key, version, bytes, max_stale)
                    .ok()
            })
            .unwrap_or(SnapshotWrite::Skipped)
    }

    fn remove(&self, scope: Option<SnapshotScope>) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.revision = state.revision.wrapping_add(1);
        if let Some(connection) = state.connect(false) {
            let result = match scope {
                Some(scope) => connection
                    .execute("DELETE FROM page_snapshots WHERE scope = ?1", [scope_name(scope)]),
                None => connection.execute("DELETE FROM page_snapshots", []),
            };
            if result.is_ok() {
                let _ = connection
                    .execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);");
            }
        }
    }
}

fn timestamp(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

fn scope_name(scope: SnapshotScope) -> String {
    match scope {
        SnapshotScope::Public => "public".to_owned(),
        SnapshotScope::Account(uid) => uid.to_string(),
    }
}

fn expire(connection: &Connection, now: i64) -> rusqlite::Result<usize> {
    connection.execute("DELETE FROM page_snapshots WHERE expires_at <= ?1", [now])
}

impl SnapshotStore for PageSnapshots {
    fn read(
        &self,
        scope: SnapshotScope,
        key: &str,
        version: u32,
        policy: SnapshotPolicy,
    ) -> SnapshotLookup<Vec<u8>> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.enabled {
            return SnapshotLookup::Miss;
        }
        state
            .connect(true)
            .and_then(|connection| {
                self.read_entry(connection, &scope_name(scope), key, version, policy)
                    .ok()
            })
            .unwrap_or(SnapshotLookup::Miss)
    }

    fn write(
        &self,
        scope: SnapshotScope,
        key: &str,
        version: u32,
        bytes: &[u8],
        max_stale: Duration,
    ) -> SnapshotWrite {
        self.put(None, scope, key, version, bytes, max_stale)
    }

    fn write_at(
        &self,
        revision: u64,
        scope: SnapshotScope,
        key: &str,
        version: u32,
        bytes: &[u8],
        max_stale: Duration,
    ) -> SnapshotWrite {
        self.put(Some(revision), scope, key, version, bytes, max_stale)
    }

    fn remove_entry(&self, scope: SnapshotScope, key: &str) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(connection) = state.connect(false) {
            let _ = connection.execute(
                "DELETE FROM page_snapshots WHERE scope = ?1 AND cache_key = ?2",
                params![scope_name(scope), key],
            );
        }
    }

    fn remove_account(&self, uid: NonZeroU64) {
        self.remove(Some(SnapshotScope::Account(uid)));
    }

    fn clear(&self) {
        self.remove(None);
    }

    fn stats(&self) -> SnapshotStats {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let enabled = state.enabled;
        if !enabled && !state.initialized {
            return SnapshotStats::default();
        }
        let Some(connection) = state.connect(false) else {
            return SnapshotStats::default();
        };
        let now = self.now();
        if enabled {
            let _ = expire(connection, now);
        }
        connection.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM page_snapshots WHERE expires_at > ?1",
            [now],
            |row| Ok(SnapshotStats { entries: row.get(0)?, bytes: row.get(1)? }),
        ).unwrap_or_default()
    }

    fn set_persist_enabled(&self, enabled: bool) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.enabled != enabled {
            state.enabled = enabled;
            state.revision = state.revision.wrapping_add(1);
        }
    }

    fn revision(&self) -> u64 {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::snapshots::{read_json, write_json};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    const POLICY: SnapshotPolicy = SnapshotPolicy {
        fresh_for: Duration::from_mins(5),
        max_stale: Duration::from_hours(24),
    };
    const PUBLIC: SnapshotScope = SnapshotScope::Public;
    const KEY: &str = "page";
    const SCHEMA: u32 = 1;

    #[derive(Default, Clone)]
    struct Clock(Arc<AtomicU64>);

    impl Clock {
        fn advance(&self, by: Duration) {
            self.0.fetch_add(by.as_secs(), Ordering::Relaxed);
        }

        fn open(&self, path: &Path, budget: u64) -> PageSnapshots {
            let clock = self.clone();
            PageSnapshots::new(Some(path.to_path_buf()), budget, move || {
                Duration::from_secs(clock.0.load(Ordering::Relaxed))
            })
        }
    }

    fn write(store: &PageSnapshots, scope: SnapshotScope, key: &str, value: &str) -> SnapshotWrite {
        store.write(scope, key, SCHEMA, value.as_bytes(), POLICY.max_stale)
    }

    fn read(store: &PageSnapshots, scope: SnapshotScope, key: &str) -> SnapshotLookup<Vec<u8>> {
        store.read(scope, key, SCHEMA, POLICY)
    }

    #[test]
    fn offline_danmaku_rules_are_scoped_to_the_saved_account() {
        use app_core::{
            danmaku::{AccountRule, BlockRule, BlockRules},
            snapshots::danmaku_rules,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let uid = NonZeroU64::MIN;
        let other = NonZeroU64::new(2).unwrap();
        let rules = BlockRules {
            owner: uid,
            rules: vec![AccountRule {
                id: Some(NonZeroU64::MIN),
                value: BlockRule::Keyword("剧透".into()),
            }],
            synced_at: SystemTime::UNIX_EPOCH,
            valid_for: Duration::from_hours(24),
        };
        danmaku_rules(uid).write(&clock.open(&path, MAX_BYTES), &rules);
        clock.advance(Duration::from_hours(48));
        let store = clock.open(&path, MAX_BYTES);
        assert!(matches!(danmaku_rules(other).read(&store), SnapshotLookup::Miss));
        let cached = danmaku_rules(uid).read(&store).into_value().unwrap();
        assert_eq!(cached.rules, rules.rules);
        assert!(!cached.fresh());
        store.remove_account(uid);
        assert!(matches!(danmaku_rules(uid).read(&store), SnapshotLookup::Miss));
    }

    #[test]
    fn media_pages_reopen_per_account_and_expire_without_reviving_removed_entries() {
        use app_core::{
            links::{LinkTarget, VideoLink},
            list::{Cursor, ListItem, ListKey, ListPage, Progress},
            snapshots::{history, watch_later},
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let uid = NonZeroU64::MIN;
        let other = NonZeroU64::new(2).unwrap();
        let later = watch_later(uid);
        let progress = Some(Progress::Elapsed(Duration::from_secs(27)));
        let target = Some(LinkTarget::Video(VideoLink::parse("BV1xx411c7mD").unwrap()));
        let page = ListPage {
            items: vec![ListItem {
                title: "视频".into(),
                subtitle: "作者".into(),
                owner_id: Some(other),
                cover: None,
                target: target.clone(),
                key: Some(ListKey::WatchLater(other)),
                progress,
                duration: Some(Duration::from_secs(120)),
                viewed_at: None,
                queueable: true,
            }],
            next: Some(Cursor::Page(std::num::NonZeroU32::new(2).unwrap())),
            categories: None,
        };
        {
            let store = clock.open(&path, MAX_BYTES);
            later.write(&store, &page);
            history(uid).write(&store, &ListPage { items: vec![], next: None, categories: None });
        }
        let store = clock.open(&path, MAX_BYTES);
        assert!(matches!(watch_later(other).read(&store), SnapshotLookup::Miss));
        let SnapshotLookup::Fresh(restored) = later.read(&store) else {
            panic!()
        };
        assert!(restored.next == page.next);
        assert_eq!(restored.items[0].target, target);
        assert_eq!(restored.items[0].progress, progress);
        clock.advance(Duration::from_secs(30));
        assert!(matches!(later.read(&store), SnapshotLookup::Stale(_)));
        store.set_persist_enabled(false);
        assert!(matches!(later.read(&store), SnapshotLookup::Miss));
        assert_eq!(later.write(&store, &page), SnapshotWrite::Skipped);
        later.remove(&store);
        drop(store);
        let store = clock.open(&path, MAX_BYTES);
        assert!(matches!(later.read(&store), SnapshotLookup::Miss));
        assert!(matches!(history(uid).read(&store), SnapshotLookup::Stale(_)));
        clock.advance(Duration::from_hours(24));
        assert!(matches!(history(uid).read(&store), SnapshotLookup::Stale(_)));
        clock.advance(Duration::from_hours(6 * 24));
        assert!(matches!(history(uid).read(&store), SnapshotLookup::Miss));
    }

    #[test]
    fn a_reopened_database_serves_fresh_then_stale_and_expires_at_max_age() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        assert_eq!(
            write(&clock.open(&path, MAX_BYTES), PUBLIC, KEY, "page"),
            SnapshotWrite::Updated
        );

        clock.advance(POLICY.fresh_for - Duration::from_secs(1));
        assert_eq!(
            read(&clock.open(&path, MAX_BYTES), PUBLIC, KEY),
            SnapshotLookup::Fresh(b"page".to_vec())
        );

        clock.advance(Duration::from_secs(1));
        let store = clock.open(&path, MAX_BYTES);
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Stale(b"page".to_vec()));
        clock.advance(POLICY.max_stale - POLICY.fresh_for);
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Miss);
        assert_eq!(store.stats(), SnapshotStats::default());
        let entries: u64 = store
            .state
            .lock()
            .unwrap()
            .connect(false)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM page_snapshots", [], |row| row.get(0))
            .unwrap();
        assert_eq!(entries, 0);
    }

    #[test]
    fn weekly_snapshots_survive_reopening_and_isolate_issues_and_readers() {
        use app_core::{
            feed::Page,
            snapshots::{weekly, weekly_issues},
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let uid = NonZeroU64::MIN;
        let issue = weekly(20, Some(uid));
        let page = Page { cards: Vec::new(), next: None };
        {
            let store = clock.open(&path, MAX_BYTES);
            let revision = store.revision();
            assert_eq!(issue.write_at(&store, revision, &page), SnapshotWrite::Updated);
            weekly_issues(Some(uid)).write_at(&store, revision, &Vec::new());
        }
        let store = clock.open(&path, MAX_BYTES);
        assert_eq!(issue.read(&store), SnapshotLookup::Fresh(page.clone()));
        assert_eq!(weekly(19, Some(uid)).read(&store), SnapshotLookup::Miss);
        assert_eq!(weekly(20, None).read(&store), SnapshotLookup::Miss);
        assert_eq!(weekly(20, NonZeroU64::new(2)).read(&store), SnapshotLookup::Miss);
        assert_eq!(weekly_issues(None).read(&store), SnapshotLookup::Miss);
        clock.advance(Duration::from_hours(24));
        assert_eq!(issue.read(&store), SnapshotLookup::Stale(page.clone()));
        let revision = store.revision();
        store.remove_account(uid);
        assert_eq!(issue.read(&store), SnapshotLookup::Miss);
        assert_eq!(weekly_issues(Some(uid)).read(&store), SnapshotLookup::Miss);
        assert_eq!(issue.write_at(&store, revision, &page), SnapshotWrite::Skipped);
    }

    #[test]
    fn equal_content_refreshes_freshness_without_rewriting_the_payload() {
        let directory = tempfile::tempdir().unwrap();
        let store = Clock::default();
        let database = store.open(&directory.path().join(FILENAME), MAX_BYTES);
        assert_eq!(write(&database, PUBLIC, KEY, "first"), SnapshotWrite::Updated);
        database
            .state
            .lock()
            .unwrap()
            .connect(false)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER forbid_payload_update BEFORE UPDATE OF payload ON page_snapshots
             BEGIN SELECT RAISE(ABORT, 'unexpected payload rewrite'); END;",
            )
            .unwrap();
        store.advance(POLICY.fresh_for);
        assert_eq!(read(&database, PUBLIC, KEY), SnapshotLookup::Stale(b"first".to_vec()));
        assert_eq!(write(&database, PUBLIC, KEY, "first"), SnapshotWrite::Unchanged);
        assert_eq!(read(&database, PUBLIC, KEY), SnapshotLookup::Fresh(b"first".to_vec()));
        store.advance(POLICY.max_stale - POLICY.fresh_for);
        assert_eq!(read(&database, PUBLIC, KEY), SnapshotLookup::Stale(b"first".to_vec()));
    }

    #[test]
    fn schema_changes_and_invalid_json_are_misses_and_can_be_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let database = Clock::default().open(&directory.path().join(FILENAME), MAX_BYTES);
        assert_eq!(write(&database, PUBLIC, KEY, "invalid"), SnapshotWrite::Updated);
        assert_eq!(
            read_json::<Vec<u64>>(&database, PUBLIC, KEY, SCHEMA, POLICY),
            SnapshotLookup::Miss
        );

        assert_eq!(
            write_json(&database, PUBLIC, KEY, SCHEMA, &vec![1_u64], POLICY.max_stale),
            SnapshotWrite::Updated
        );
        assert_eq!(
            read_json::<Vec<u64>>(&database, PUBLIC, KEY, SCHEMA, POLICY),
            SnapshotLookup::Fresh(vec![1])
        );
        assert_eq!(
            read_json::<Vec<u64>>(&database, PUBLIC, KEY, SCHEMA + 1, POLICY),
            SnapshotLookup::Miss
        );

        assert_eq!(
            write_json(&database, PUBLIC, KEY, SCHEMA + 1, &vec![1_u64], POLICY.max_stale),
            SnapshotWrite::Updated
        );
        assert_eq!(
            read_json::<Vec<u64>>(&database, PUBLIC, KEY, SCHEMA + 1, POLICY),
            SnapshotLookup::Fresh(vec![1])
        );
    }

    #[test]
    fn removing_one_account_does_not_affect_public_or_other_uid_snapshots() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let uid = NonZeroU64::MIN;
        let a = SnapshotScope::Account(uid);
        let b = SnapshotScope::Account(NonZeroU64::MAX);
        let store = clock.open(&path, MAX_BYTES);
        for (scope, value) in [(PUBLIC, "public"), (a, "one"), (b, "two")] {
            assert_eq!(write(&store, scope, KEY, value), SnapshotWrite::Updated);
            assert_eq!(read(&store, scope, KEY), SnapshotLookup::Fresh(value.as_bytes().to_vec()));
        }
        store.set_persist_enabled(false);
        store.remove_account(uid);
        drop(store);
        let store = clock.open(&path, MAX_BYTES);
        assert_eq!(read(&store, a, KEY), SnapshotLookup::Miss);
        assert_eq!(read(&store, b, KEY), SnapshotLookup::Fresh(b"two".to_vec()));
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Fresh(b"public".to_vec()));
    }

    #[test]
    fn incognito_never_creates_a_database_or_updates_an_existing_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let store = clock.open(&path, MAX_BYTES);
        store.set_persist_enabled(false);
        assert_eq!(write(&store, PUBLIC, KEY, "private"), SnapshotWrite::Skipped);
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Miss);
        assert!(!path.exists());

        store.set_persist_enabled(true);
        assert_eq!(write(&store, PUBLIC, KEY, "normal"), SnapshotWrite::Updated);
        store.set_persist_enabled(false);
        clock.advance(POLICY.fresh_for);
        assert_eq!(write(&store, PUBLIC, KEY, "normal"), SnapshotWrite::Skipped);
        assert_eq!(write(&store, PUBLIC, "new", "private"), SnapshotWrite::Skipped);
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Miss);
        drop(store);
        let reopened = clock.open(&path, MAX_BYTES);
        assert_eq!(read(&reopened, PUBLIC, KEY), SnapshotLookup::Stale(b"normal".to_vec()));
        assert_eq!(read(&reopened, PUBLIC, "new"), SnapshotLookup::Miss);
    }

    #[test]
    fn capacity_evicts_the_least_recently_used_snapshot_and_clear_is_visible_on_other_connections() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILENAME);
        let clock = Clock::default();
        let store = clock.open(&path, 6);
        write(&store, PUBLIC, "keep", "one");
        clock.advance(Duration::from_secs(1));
        write(&store, PUBLIC, "evict", "two");
        clock.advance(Duration::from_secs(1));
        assert!(matches!(read(&store, PUBLIC, "keep"), SnapshotLookup::Fresh(_)));
        clock.advance(Duration::from_secs(1));
        write(&store, PUBLIC, "new", "new");

        let reopened = clock.open(&path, 6);
        assert_eq!(reopened.stats(), SnapshotStats { entries: 2, bytes: 6 });
        assert_eq!(read(&reopened, PUBLIC, "evict"), SnapshotLookup::Miss);
        assert!(matches!(read(&reopened, PUBLIC, "keep"), SnapshotLookup::Fresh(_)));
        assert!(matches!(read(&reopened, PUBLIC, "new"), SnapshotLookup::Fresh(_)));
        store.clear();
        assert_eq!(reopened.stats(), SnapshotStats::default());
        assert_eq!(read(&reopened, PUBLIC, "keep"), SnapshotLookup::Miss);
        assert_eq!(read(&reopened, PUBLIC, "new"), SnapshotLookup::Miss);
    }

    #[test]
    fn a_request_started_before_clear_removal_or_a_privacy_toggle_cannot_restore_deleted_data() {
        let store = PageSnapshots::new(None, MAX_BYTES, || Duration::ZERO);
        let scope = SnapshotScope::Account(NonZeroU64::MIN);
        for invalidate in [
            PageSnapshots::clear,
            |store: &PageSnapshots| store.remove_account(NonZeroU64::MIN),
            |store: &PageSnapshots| {
                store.set_persist_enabled(false);
                store.set_persist_enabled(true);
            },
        ] {
            let revision = store.revision();
            invalidate(&store);
            assert_eq!(
                store.write_at(revision, scope, KEY, SCHEMA, b"old", POLICY.max_stale),
                SnapshotWrite::Skipped
            );
            assert_eq!(read(&store, scope, KEY), SnapshotLookup::Miss);
        }
    }

    #[test]
    fn an_unopenable_disk_database_falls_back_to_working_in_memory_snapshots() {
        let directory = tempfile::tempdir().unwrap();
        let store = Clock::default().open(directory.path(), MAX_BYTES);
        assert_eq!(write(&store, PUBLIC, KEY, "memory"), SnapshotWrite::Updated);
        assert_eq!(read(&store, PUBLIC, KEY), SnapshotLookup::Fresh(b"memory".to_vec()));
    }
}
