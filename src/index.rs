//! The index: one SQLite file, `.basalt/index.db`, with FTS5 full text search.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::chunk::Passage;
use crate::error::{Error, Result};
use crate::init::INDEX_DIR;

/// File name of the index inside `.basalt/`.
pub const INDEX_FILE: &str = "index.db";

const SCHEMA: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS passages USING fts5(
    file UNINDEXED,
    heading_path,
    start_line UNINDEXED,
    end_line UNINDEXED,
    text,
    tokenize = 'unicode61 remove_diacritics 2'
)";

/// One stored passage, with the file it came from (relative to the collection root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    pub passage: Passage,
}

/// An open index connection.
pub struct Index {
    conn: Connection,
}

/// Path of the index file for a collection root.
#[must_use]
pub fn index_path(root: &Path) -> PathBuf {
    root.join(INDEX_DIR).join(INDEX_FILE)
}

impl Index {
    /// Opens the index, creating the file and its table when they do not exist yet.
    pub fn open(root: &Path) -> Result<Self> {
        let dir = root.join(INDEX_DIR);
        fs::create_dir_all(&dir).map_err(|source| Error::Io {
            path: dir.clone(),
            source,
        })?;
        let conn = Connection::open(index_path(root))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// Opens an index that `sync` has already built; fails when there is none.
    pub fn open_existing(root: &Path) -> Result<Self> {
        if !index_path(root).is_file() {
            return Err(Error::Db(format!(
                "there is no index yet at {}",
                index_path(root).display()
            )));
        }
        Self::open(root)
    }

    /// Replaces every stored passage with `entries`, in one transaction.
    pub fn replace_all(&mut self, entries: &[Entry]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM passages", [])?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO passages (file, heading_path, start_line, end_line, text)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for entry in entries {
                insert.execute(params![
                    entry.file,
                    entry.passage.heading_path,
                    entry.passage.start_line as i64,
                    entry.passage.end_line as i64,
                    entry.passage.text,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Passages matching an FTS5 expression, best match first.
    pub fn search(&self, expression: &str, limit: usize) -> Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare(
            "SELECT file, heading_path, start_line, end_line, text
             FROM passages WHERE passages MATCH ?1
             ORDER BY bm25(passages) LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![expression, limit as i64], |row| {
                Ok(Entry {
                    file: row.get(0)?,
                    passage: Passage {
                        heading_path: row.get(1)?,
                        start_line: row.get::<_, i64>(2)? as usize,
                        end_line: row.get::<_, i64>(3)? as usize,
                        text: row.get(4)?,
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
