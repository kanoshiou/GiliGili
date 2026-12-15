use std::collections::HashMap;
use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use app_core::{
    accounts::Identity,
    history::{
        AccountResume, HistoryResult, LocalWatch, PlaybackActivity, PlaybackHistory, PlaybackSettings,
        ResumePoint, WatchPoint, WatchProgress,
    },
    links::Bvid,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Error, OptionalExtension, Result, Row, Transaction, params, types::Type};

use super::{HistoryStore, ANONYMOUS_ACCOUNT, account_uid};

const COMPLETED_MS: i64 = -1;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS playback_resume (
        account_uid TEXT NOT NULL,
        bvid TEXT NOT NULL,
        cid INTEGER CHECK (cid > 0),
        part INTEGER CHECK (part > 0),
        position_ms INTEGER CHECK (position_ms >= -1),
        last_synced_cid INTEGER CHECK (last_synced_cid > 0),
        last_synced_ms INTEGER CHECK (last_synced_ms >= -1),
        PRIMARY KEY (account_uid, bvid),
        CHECK ((cid IS NULL) = (part IS NULL) AND (cid IS NULL) = (position_ms IS NULL)),
        CHECK ((last_synced_cid IS NULL) = (last_synced_ms IS NULL)),
        CHECK (cid IS NOT NULL OR last_synced_cid IS NOT NULL)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS playback_settings (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        double_click_seek INTEGER NOT NULL CHECK (double_click_seek IN (0, 1)),
        seek_seconds INTEGER NOT NULL CHECK (seek_seconds IN (5, 10, 15))
    ) STRICT;
    CREATE TABLE IF NOT EXISTS playback_activity (
        recency INTEGER PRIMARY KEY,
        account_uid TEXT NOT NULL,
        bvid TEXT NOT NULL,
        part INTEGER NOT NULL CHECK (part > 0),
        cid INTEGER CHECK (cid > 0),
        position_ms INTEGER NOT NULL CHECK (position_ms >= -1 AND position_ms <> 0),
        watched_at_ms INTEGER,
        UNIQUE (account_uid, bvid, part)
    ) STRICT;
";

pub(super) fn migrate(transaction: &Transaction<'_>) -> Result<()> {
    let (legacy, activity_exists, activity_has_timestamp): (bool, bool, bool) = transaction.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'playback_resume')
            AND NOT EXISTS (SELECT 1 FROM pragma_table_info('playback_resume') WHERE name = 'account_uid'),
            EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'playback_activity'),
            EXISTS (SELECT 1 FROM pragma_table_info('playback_activity') WHERE name = 'watched_at_ms')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if legacy {
        transaction.execute_batch("ALTER TABLE playback_resume RENAME TO playback_resume_legacy")?;
    }
    transaction.execute_batch(SCHEMA)?;
    if legacy {
        transaction.execute(
            "INSERT INTO playback_resume (rowid, account_uid, bvid, cid, part, position_ms)
             SELECT rowid, ?1, bvid, cid, part, position_ms FROM playback_resume_legacy",
            [ANONYMOUS_ACCOUNT],
        )?;
        transaction.execute_batch("DROP TABLE playback_resume_legacy")?;
    }
    if !activity_exists {
        transaction.execute(
            "INSERT INTO playback_activity (recency, account_uid, bvid, part, cid, position_ms)
             SELECT rowid, account_uid, bvid, part, cid, position_ms FROM playback_resume
             WHERE cid IS NOT NULL AND part BETWEEN 1 AND ?1
               AND (position_ms > 0 OR (position_ms = ?2 AND account_uid <> ?3))",
            params![u32::MAX, COMPLETED_MS, ANONYMOUS_ACCOUNT],
        )?;
    } else if !activity_has_timestamp {
        transaction.execute_batch(
            "ALTER TABLE playback_activity ADD COLUMN cid INTEGER CHECK (cid > 0);
             ALTER TABLE playback_activity ADD COLUMN watched_at_ms INTEGER;",
        )?;
    }
    Ok(())
}

impl PlaybackHistory for HistoryStore {
    fn playback_settings(&self) -> HistoryResult<PlaybackSettings> {
        Ok(self
            .connection
            .query_row("SELECT seek_seconds FROM playback_settings WHERE id = 1", [], |row| {
                Ok(PlaybackSettings { seek_seconds: row.get(0)? })
            })
            .optional()
            .map(Option::unwrap_or_default)?)
    }

    fn set_playback_settings(&self, settings: PlaybackSettings) -> HistoryResult<()> {
        self.connection.execute(
            "INSERT INTO playback_settings (id, double_click_seek, seek_seconds)
             VALUES (1, 1, ?1)
             ON CONFLICT (id) DO UPDATE SET seek_seconds = excluded.seek_seconds",
            [settings.seek_seconds],
        )?;
        Ok(())
    }

    fn resume(&self, identity: Identity, bvid: &Bvid) -> HistoryResult<Option<(i64, ResumePoint)>> {
        let account = account_uid(identity);
        let resume = self
            .connection
            .query_row(
                "SELECT cid, part, position_ms, rowid FROM playback_resume
                 WHERE account_uid IN (?1, ?2) AND bvid = ?3 AND cid IS NOT NULL
                 ORDER BY account_uid = ?1 DESC LIMIT 1",
                params![account.as_ref(), ANONYMOUS_ACCOUNT, bvid.as_str()],
                |row| Ok((row.get(3)?, read_local_watch(row)?)),
            )
            .optional()?;
        Ok(resume.and_then(|(recency, local)| local?.resume_point().map(|point| (recency, point))))
    }

    fn save_resume(&self, bvid: &Bvid, point: ResumePoint) -> HistoryResult<()> {
        let position_ms = position_ms(point.position)?;
        if position_ms == 0 {
            return self.clear_resume(bvid, point.cid);
        }

        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT OR REPLACE INTO playback_resume (account_uid, bvid, cid, part, position_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ANONYMOUS_ACCOUNT, bvid.as_str(), point.cid, point.part, position_ms],
        )?;
        save_activity(&transaction, ANONYMOUS_ACCOUNT, bvid, point.part, point.cid, position_ms)?;
        transaction.commit()?;
        Ok(())
    }

    fn clear_resume(&self, bvid: &Bvid, cid: NonZeroU64) -> HistoryResult<()> {
        clear_guest_resume(&self.connection, bvid, cid)?;
        Ok(())
    }

    fn save_guest_completion(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        part: NonZeroU32,
    ) -> HistoryResult<()> {
        let transaction = self.connection.unchecked_transaction()?;
        clear_guest_resume(&transaction, bvid, cid)?;
        save_activity(&transaction, ANONYMOUS_ACCOUNT, bvid, part, cid, COMPLETED_MS)?;
        transaction.commit()?;
        Ok(())
    }

    fn playback_activity(
        &self,
        identity: Identity,
        bvids: &[Bvid],
    ) -> HistoryResult<HashMap<Bvid, Vec<PlaybackActivity>>> {
        if bvids.is_empty() {
            return Ok(HashMap::new());
        }
        let account = account_uid(identity);
        let mut query = self.connection.prepare(
            "SELECT bvid, part, cid, recency, position_ms, watched_at_ms FROM playback_activity
             WHERE account_uid = ?1 AND bvid IN (SELECT value FROM json_each(?2))
             ORDER BY recency DESC",
        )?;
        let mut rows = query.query(params![account.as_ref(), serde_json::to_string(bvids)?])?;
        let mut activity = HashMap::<_, Vec<_>>::new();
        while let Some(row) = rows.next()? {
            let bvid = Bvid::try_from(row.get::<_, String>(0)?)
                .map_err(|error| Error::FromSqlConversionFailure(0, Type::Text, error.into()))?;
            let watched_at = row
                .get::<_, Option<i64>>(5)?
                .map(|millis| {
                    DateTime::from_timestamp_millis(millis)
                        .ok_or(Error::IntegralValueOutOfRange(5, millis))
                })
                .transpose()?;
            activity.entry(bvid).or_default().push(PlaybackActivity {
                part: row.get(1)?,
                cid: row.get(2)?,
                recency: row.get(3)?,
                progress: read_progress(row, 4)?,
                watched_at,
            });
        }
        Ok(activity)
    }

    fn account_resume(&self, uid: NonZeroU64, bvid: &Bvid) -> HistoryResult<AccountResume> {
        Ok(self
            .connection
            .query_row(
                "SELECT cid, part, position_ms, last_synced_cid, last_synced_ms FROM playback_resume
                 WHERE account_uid = ?1 AND bvid = ?2",
                params![uid.to_string(), bvid.as_str()],
                read_account_resume,
            )
            .optional()?
            .unwrap_or_default())
    }

    fn save_account_resume(&self, uid: NonZeroU64, bvid: &Bvid, watch: LocalWatch) -> HistoryResult<()> {
        let account = uid.to_string();
        let position_ms = watch_ms(watch.point.progress)?;
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO playback_resume (account_uid, bvid, cid, part, position_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_uid, bvid) DO UPDATE SET
                 rowid = excluded.rowid,
                 cid = excluded.cid,
                 part = excluded.part,
                 position_ms = excluded.position_ms",
            params![account, bvid.as_str(), watch.point.cid, watch.part, position_ms],
        )?;
        save_activity(&transaction, &account, bvid, watch.part, watch.point.cid, position_ms)?;
        transaction.commit()?;
        Ok(())
    }

    fn save_synced_resume(&self, uid: NonZeroU64, bvid: &Bvid, point: WatchPoint) -> HistoryResult<()> {
        self.connection.execute(
            "INSERT INTO playback_resume (account_uid, bvid, last_synced_cid, last_synced_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_uid, bvid) DO UPDATE SET
                 last_synced_cid = excluded.last_synced_cid,
                 last_synced_ms = excluded.last_synced_ms",
            params![uid.to_string(), bvid.as_str(), point.cid, watch_ms(point.progress)?],
        )?;
        Ok(())
    }
}

fn save_activity(
    transaction: &Transaction<'_>,
    account: &str,
    bvid: &Bvid,
    part: NonZeroU32,
    cid: NonZeroU64,
    position_ms: i64,
) -> Result<()> {
    if position_ms != 0 {
        transaction.execute(
            "INSERT OR REPLACE INTO playback_activity (account_uid, bvid, part, cid, position_ms, watched_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![account, bvid.as_str(), part, cid, position_ms, Utc::now().timestamp_millis()],
        )?;
    }
    Ok(())
}

fn clear_guest_resume(connection: &Connection, bvid: &Bvid, cid: NonZeroU64) -> Result<()> {
    connection.execute(
        "DELETE FROM playback_resume WHERE account_uid = ?1 AND bvid = ?2 AND cid = ?3",
        params![ANONYMOUS_ACCOUNT, bvid.as_str(), cid],
    )?;
    Ok(())
}

fn position_ms(position: Duration) -> Result<i64> {
    i64::try_from(position.as_millis()).map_err(|error| Error::ToSqlConversionFailure(error.into()))
}

fn watch_ms(progress: WatchProgress) -> Result<i64> {
    match progress {
        WatchProgress::At(position) => position_ms(position),
        WatchProgress::Completed => Ok(COMPLETED_MS),
    }
}

fn read_account_resume(row: &Row<'_>) -> Result<AccountResume> {
    Ok(AccountResume {
        local: read_local_watch(row)?,
        last_synced: read_point(row, 3, 4)?,
    })
}

fn read_local_watch(row: &Row<'_>) -> Result<Option<LocalWatch>> {
    let Some(point) = read_point(row, 0, 2)? else {
        return Ok(None);
    };
    Ok(Some(LocalWatch { point, part: row.get(1)? }))
}

fn read_point(row: &Row<'_>, cid: usize, ms: usize) -> Result<Option<WatchPoint>> {
    let Some(cid) = row.get(cid)? else {
        return Ok(None);
    };
    Ok(Some(WatchPoint { cid, progress: read_progress(row, ms)? }))
}

fn read_progress(row: &Row<'_>, ms: usize) -> Result<WatchProgress> {
    match row.get::<_, i64>(ms)? {
        COMPLETED_MS => Ok(WatchProgress::Completed),
        position => u64::try_from(position)
            .map(|millis| WatchProgress::At(Duration::from_millis(millis)))
            .map_err(|_| Error::IntegralValueOutOfRange(ms, position)),
    }
}
