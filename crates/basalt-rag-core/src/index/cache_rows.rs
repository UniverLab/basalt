//! The rows of the cache file: the only code that reads and writes them.

use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::error::{Error, Result};

/// Schema of the cache file: one row per value, keyed by stage and key, with its checksum.
const CACHE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS entries (
    stage TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    checksum TEXT NOT NULL,
    PRIMARY KEY (stage, key)
);";

/// The rows of the cache file. The cache module decides what they mean; this is the only
/// place that reads and writes them. A cache with no file behind it answers every read with
/// nothing and refuses every write.
pub struct CacheRows {
    conn: Option<Connection>,
}

impl CacheRows {
    /// Rows of no file: every read is empty.
    #[must_use]
    pub fn none() -> Self {
        Self { conn: None }
    }

    /// Opens the cache file at `path`, creating its table when needed.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(CACHE_SCHEMA)?;
        Ok(Self { conn: Some(conn) })
    }

    /// Opens the cache file at `path` for reading only.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Self { conn: Some(conn) })
    }

    /// The value and checksum stored under `key` in `stage`, if there is a row.
    pub fn get(&self, stage: &str, key: &str) -> Result<Option<(Vec<u8>, String)>> {
        let Some(conn) = &self.conn else {
            return Ok(None);
        };
        let row = conn
            .query_row(
                "SELECT value, checksum FROM entries WHERE stage = ?1 AND key = ?2",
                params![stage, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    /// Writes rows of one stage in a single transaction; `(key, value, checksum)` per row.
    /// A row with the same key is replaced.
    pub fn put_rows(&mut self, stage: &str, rows: &[(String, Vec<u8>, String)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let conn = self.writable()?;
        let tx = conn.transaction()?;
        for (key, value, checksum) in rows {
            tx.execute(
                "INSERT OR REPLACE INTO entries (stage, key, value, checksum)
                 VALUES (?1, ?2, ?3, ?4)",
                params![stage, key, value, checksum],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Rows and bytes per stage, as `(stage, rows, bytes)`, for the stages that have any.
    pub fn sizes(&self) -> Result<Vec<(String, usize, u64)>> {
        let Some(conn) = &self.conn else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare(
            "SELECT stage, COUNT(*), COALESCE(SUM(LENGTH(value)), 0)
             FROM entries GROUP BY stage ORDER BY stage",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let entries: i64 = row.get(1)?;
                let bytes: i64 = row.get(2)?;
                Ok((
                    row.get::<_, String>(0)?,
                    usize::try_from(entries).unwrap_or(0),
                    u64::try_from(bytes).unwrap_or(0),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every row as `(stage, key, bytes)`.
    pub fn all_rows(&self) -> Result<Vec<(String, String, u64)>> {
        let Some(conn) = &self.conn else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare("SELECT stage, key, LENGTH(value) FROM entries")?;
        let rows = stmt
            .query_map([], |row| {
                let bytes: i64 = row.get(2)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    u64::try_from(bytes).unwrap_or(0),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Deletes the rows `(stage, key)` in a single transaction.
    pub fn delete_rows(&mut self, rows: &[(String, String)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let conn = self.writable()?;
        let tx = conn.transaction()?;
        for (stage, key) in rows {
            tx.execute(
                "DELETE FROM entries WHERE stage = ?1 AND key = ?2",
                params![stage, key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn writable(&mut self) -> Result<&mut Connection> {
        self.conn
            .as_mut()
            .ok_or_else(|| Error::Internal("the cache is not open for writing".to_owned()))
    }
}
