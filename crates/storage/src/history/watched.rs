use std::{io, time::SystemTime};

use app_core::{
    history::{
        HistoryResult, WatchedCoverage, WatchedHistory, WatchedKey, WatchedMedia, WatchedRevision,
        WatchedSave,
    },
    timeline::{TimeRange, WatchedIntervals},
};
use rusqlite::{Connection, Error, Result, Row, Transaction, TransactionBehavior, params, types::Type};

use super::HistoryStore;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS watched_revision (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        revision INTEGER NOT NULL CHECK (revision >= 0)
    ) STRICT;
    INSERT OR IGNORE INTO watched_revision (id, revision) VALUES (1, 0);
    CREATE TABLE IF NOT EXISTS watched_intervals (
        account_uid TEXT NOT NULL,
        media_kind INTEGER NOT NULL CHECK (media_kind IN (0, 1)),
        media_key BLOB NOT NULL,
        start REAL NOT NULL CHECK (start >= 0),
        end REAL NOT NULL CHECK (end > start),
        PRIMARY KEY (account_uid, media_kind, media_key, start)
    ) STRICT, WITHOUT ROWID;
";

struct StoredKey {
    uid: String,
    kind: i64,
    media: Vec<u8>,
}

impl From<&WatchedKey> for StoredKey {
    fn from(key: &WatchedKey) -> Self {
        let uid = super::account_uid(key.identity).into_owned();
        let (kind, media) = match &key.media {
            WatchedMedia::Part { bvid, cid } => {
                let mut bytes = cid.get().to_le_bytes().to_vec();
                bytes.extend_from_slice(bvid.as_str().as_bytes());
                (0, bytes)
            }
            WatchedMedia::File(file) => {
                let mut bytes = file.byte_len.to_le_bytes().to_vec();
                let (before_epoch, modified) = match file.modified.duration_since(SystemTime::UNIX_EPOCH)
                {
                    Ok(time) => (false, time),
                    Err(error) => (true, error.duration()),
                };
                bytes.push(u8::from(before_epoch));
                bytes.extend_from_slice(&modified.as_secs().to_le_bytes());
                bytes.extend_from_slice(&modified.subsec_nanos().to_le_bytes());
                bytes.extend_from_slice(file.path.as_bytes());
                (1, bytes)
            }
        };
        Self { uid, kind, media }
    }
}

impl WatchedHistory for HistoryStore {
    fn watched_coverage(&self, key: &WatchedKey) -> HistoryResult<WatchedCoverage> {
        let key = StoredKey::from(key);
        let transaction = Transaction::new_unchecked(&self.connection, TransactionBehavior::Deferred)?;
        let revision = revision(&transaction)?;
        let intervals = {
            let mut statement = transaction.prepare(
                "SELECT start, end FROM watched_intervals
                 WHERE account_uid = ?1 AND media_kind = ?2 AND media_key = ?3
                 ORDER BY start",
            )?;
            let rows = statement.query_map(params![key.uid, key.kind, key.media], read_range)?;
            let mut intervals = WatchedIntervals::default();
            for row in rows {
                intervals.insert(row?);
            }
            intervals
        };
        transaction.commit()?;
        Ok(WatchedCoverage { revision, intervals })
    }

    fn merge_watched_coverage(
        &self,
        key: &WatchedKey,
        expected: WatchedRevision,
        intervals: &WatchedIntervals,
    ) -> HistoryResult<WatchedSave> {
        let key = StoredKey::from(key);
        let transaction = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)?;
        if revision(&transaction)? != expected {
            return Ok(WatchedSave::Cleared);
        }
        for range in intervals.as_slice() {
            merge_range(&transaction, &key, *range)?;
        }
        transaction.commit()?;
        Ok(WatchedSave::Saved)
    }

    fn clear_watched_coverage(&self) -> HistoryResult<()> {
        let transaction = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM watched_intervals", [])?;
        transaction.execute("UPDATE watched_revision SET revision = revision + 1 WHERE id = 1", [])?;
        transaction.commit()?;
        Ok(())
    }
}

fn revision(connection: &Connection) -> Result<WatchedRevision> {
    connection.query_row("SELECT revision FROM watched_revision WHERE id = 1", [], |row| {
        row.get(0).map(WatchedRevision)
    })
}

fn read_range(row: &Row<'_>) -> Result<TimeRange> {
    TimeRange::new(row.get(0)?, row.get(1)?).ok_or_else(|| {
        Error::FromSqlConversionFailure(
            0,
            Type::Real,
            io::Error::new(io::ErrorKind::InvalidData, "invalid watched interval").into(),
        )
    })
}

fn merge_range(transaction: &Transaction<'_>, key: &StoredKey, range: TimeRange) -> Result<()> {
    let (mut intervals, first, last) = {
        let mut statement = transaction.prepare(
            "SELECT start, end FROM watched_intervals
             WHERE account_uid = ?1 AND media_kind = ?2 AND media_key = ?3
               AND start >= coalesce((
                 SELECT max(start) FROM watched_intervals
                 WHERE account_uid = ?1 AND media_kind = ?2 AND media_key = ?3 AND start < ?4
               ), ?4) AND start <= ?5 AND end >= ?4
             ORDER BY start",
        )?;
        let rows = statement
            .query_map(params![key.uid, key.kind, key.media, range.start(), range.end()], read_range)?;
        let mut intervals = WatchedIntervals::default();
        let mut first = None;
        let mut last = None;
        for row in rows {
            let overlap = row?;
            first.get_or_insert(overlap.start());
            last = Some(overlap.start());
            intervals.insert(overlap);
        }
        (intervals, first, last)
    };
    if !intervals.insert(range) {
        return Ok(());
    }
    if let (Some(first), Some(last)) = (first, last) {
        transaction
            .prepare(
                "DELETE FROM watched_intervals
             WHERE account_uid = ?1 AND media_kind = ?2 AND media_key = ?3 AND start BETWEEN ?4 AND ?5",
            )?
            .execute(params![key.uid, key.kind, key.media, first, last])?;
    }
    let merged = intervals.as_slice()[0];
    transaction
        .prepare(
            "INSERT INTO watched_intervals (account_uid, media_kind, media_key, start, end)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![key.uid, key.kind, key.media, merged.start(), merged.end()])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, time::Duration};

    use app_core::{
        accounts::Identity,
        history::{LocalFileVersion, PlaybackHistory, ResumePoint},
        links::Bvid,
    };

    use super::*;

    fn part(identity: Identity, bvid: &str, cid: u64) -> WatchedKey {
        WatchedKey {
            identity,
            media: WatchedMedia::Part {
                bvid: Bvid::parse(bvid).unwrap(),
                cid: NonZeroU64::new(cid).unwrap(),
            },
        }
    }

    fn file(path: &str, byte_len: u64, nanos: u64) -> WatchedKey {
        WatchedKey {
            identity: Identity::Guest,
            media: WatchedMedia::File(LocalFileVersion {
                path: path.to_owned(),
                byte_len,
                modified: SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos),
            }),
        }
    }

    fn intervals(ranges: &[(f64, f64)]) -> WatchedIntervals {
        let mut intervals = WatchedIntervals::default();
        for &(start, end) in ranges {
            intervals.insert(TimeRange::new(start, end).unwrap());
        }
        intervals
    }

    fn save(store: &HistoryStore, key: &WatchedKey, ranges: &[(f64, f64)]) -> WatchedSave {
        let revision = store.watched_coverage(key).unwrap().revision;
        store.merge_watched_coverage(key, revision, &intervals(ranges)).unwrap()
    }

    fn assert_intervals(store: &HistoryStore, key: &WatchedKey, ranges: &[(f64, f64)]) {
        assert_eq!(
            store.watched_coverage(key).unwrap().intervals.as_slice(),
            intervals(ranges).as_slice()
        );
    }

    #[test]
    fn reopen_preserves_real_gaps_and_separates_history_identity_video_and_actual_part() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(HistoryStore::FILENAME);
        let bvid = "BV1mK4y1C7Bz";
        let key = part(Identity::Guest, bvid, 10);
        let ranges = [(0., 1.25), (1.250_000_01, 4.)];
        {
            let store = HistoryStore::open(&path).unwrap();
            assert_eq!(save(&store, &key, &ranges), WatchedSave::Saved);
        }
        let store = HistoryStore::open(&path).unwrap();
        assert_intervals(&store, &key, &ranges);
        assert_intervals(&store, &part(Identity::Guest, bvid, 11), &[]);
        assert_intervals(&store, &part(Identity::Guest, "BV17x411w7KC", 10), &[]);
        assert_intervals(&store, &part(Identity::Saved(NonZeroU64::MIN), bvid, 10), &[]);
    }

    #[test]
    fn raw_local_files_are_separated_by_path_and_version() {
        let store = HistoryStore::open(":memory:").unwrap();
        let key = file("/local/test.mp4", 512, 100);
        let ranges = [(2.5, 3.4)];
        save(&store, &key, &ranges);
        assert_intervals(&store, &key, &ranges);
        assert_intervals(&store, &file("/local/test.mp4", 512, 101), &[]);
        assert_intervals(&store, &file("/local/test.mp4", 513, 100), &[]);
        assert_intervals(&store, &file("/other/test.mp4", 512, 100), &[]);
    }

    #[test]
    fn stale_readers_can_merge_overlaps_and_adjacent_intervals_without_losing_gaps() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(HistoryStore::FILENAME);
        let store = HistoryStore::open(&path).unwrap();
        let other = HistoryStore::open(&path).unwrap();
        let key = part(Identity::Guest, "BV1mK4y1C7Bz", 10);
        let read = store.watched_coverage(&key).unwrap();
        let old_read = other.watched_coverage(&key).unwrap();
        store
            .merge_watched_coverage(&key, read.revision, &intervals(&[(1., 3.), (4., 5.), (9., 10.)]))
            .unwrap();
        other
            .merge_watched_coverage(&key, old_read.revision, &intervals(&[(2., 4.), (12., 13.)]))
            .unwrap();
        assert_intervals(&store, &key, &[(1., 5.), (9., 10.), (12., 13.)]);
        assert_eq!(save(&store, &key, &[(1.5, 4.5)]), WatchedSave::Saved);
        assert_intervals(&store, &key, &[(1., 5.), (9., 10.), (12., 13.)]);
    }

    #[test]
    fn clear_rejects_preclear_writes_after_restart_without_clearing_resume() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(HistoryStore::FILENAME);
        let bvid = Bvid::parse("BV1mK4y1C7Bz").unwrap();
        let key = part(Identity::Guest, bvid.as_str(), 10);
        let point = ResumePoint {
            cid: NonZeroU64::new(10).unwrap(),
            part: std::num::NonZeroU32::MIN,
            position: Duration::from_secs(2),
        };
        let previous = {
            let store = HistoryStore::open(&path).unwrap();
            store.save_resume(&bvid, point).unwrap();
            save(&store, &key, &[(0., 1.)]);
            let previous = store.watched_coverage(&key).unwrap().revision;
            store.clear_watched_coverage().unwrap();
            previous
        };
        let store = HistoryStore::open(&path).unwrap();
        assert_eq!(
            store
                .merge_watched_coverage(&key, previous, &intervals(&[(0., 1.)]))
                .unwrap(),
            WatchedSave::Cleared
        );
        assert_intervals(&store, &key, &[]);
        assert_eq!(
            store.resume(Identity::Guest, &bvid).unwrap().map(|(_, point)| point),
            Some(point)
        );
        assert_eq!(save(&store, &key, &[(3., 4.)]), WatchedSave::Saved);
        assert_intervals(&store, &key, &[(3., 4.)]);
    }
}
