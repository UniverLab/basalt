//! The index: one SQLite file, `.basalt/index.db`, with FTS5 word search and
//! `sqlite-vec` vector search.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::chunk::Passage;
use crate::error::{Error, Result};
use crate::init::INDEX_DIR;
use crate::vectors;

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

/// A passage found by a search, with its rowid, which links it to its vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: i64,
    pub entry: Entry,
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
    /// Opens the index, creating the file and its tables when they do not exist yet.
    pub fn open(root: &Path) -> Result<Self> {
        let dir = root.join(INDEX_DIR);
        fs::create_dir_all(&dir).map_err(|source| Error::Io {
            path: dir.clone(),
            source,
        })?;
        crate::sqlite_ext::register_extension();
        let conn = Connection::open(index_path(root))?;
        conn.execute_batch(SCHEMA)?;
        vectors::create_tables(&conn)?;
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

    /// Replaces every passage and vector with `entries` and `vectors`, and records `model`.
    /// All of it happens in one transaction: a failure leaves the previous index as it was.
    pub fn replace_all(
        &mut self,
        entries: &[Entry],
        vectors: &[Vec<f32>],
        model: &str,
    ) -> Result<()> {
        if entries.len() != vectors.len() {
            return Err(Error::Db(format!(
                "{} passages but {} vectors",
                entries.len(),
                vectors.len()
            )));
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM passage_vectors", [])?;
        tx.execute("DELETE FROM passages", [])?;
        for (entry, vector) in entries.iter().zip(vectors) {
            insert_passage(&tx, entry)?;
            tx.execute(
                "INSERT INTO passage_vectors (rowid, embedding) VALUES (?1, ?2)",
                params![tx.last_insert_rowid(), vectors::encode(vector)],
            )?;
        }
        vectors::set_model(&tx, model)?;
        tx.commit()?;
        Ok(())
    }

    /// Passages matching an FTS5 expression, best match first, at most `limit`.
    pub fn search(&self, expression: &str, limit: usize) -> Result<Vec<Found>> {
        let mut stmt = self.conn.prepare(
            "SELECT rowid, file, heading_path, start_line, end_line, text
             FROM passages WHERE passages MATCH ?1
             ORDER BY bm25(passages) LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![expression, to_i64(limit)?], found_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Rowids of the `k` passages whose vectors are nearest to `vector`, nearest first.
    pub fn nearest(&self, vector: &[f32], k: usize) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT rowid FROM passage_vectors
             WHERE embedding MATCH ?1 AND k = ?2 ORDER BY distance",
        )?;
        let ids = stmt
            .query_map(params![vectors::encode(vector), to_i64(k)?], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(ids)
    }

    /// The passages with these rowids, in the order given.
    pub fn passages(&self, ids: &[i64]) -> Result<Vec<Found>> {
        let mut stmt = self.conn.prepare(
            "SELECT rowid, file, heading_path, start_line, end_line, text
             FROM passages WHERE rowid = ?1",
        )?;
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            found.push(stmt.query_row(params![id], found_row)?);
        }
        Ok(found)
    }

    /// The model recorded when the index was last built, if any.
    pub fn stored_model(&self) -> Result<Option<String>> {
        vectors::stored_model(&self.conn)
    }
}

fn insert_passage(tx: &rusqlite::Transaction<'_>, entry: &Entry) -> Result<()> {
    tx.execute(
        "INSERT INTO passages (file, heading_path, start_line, end_line, text)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            entry.file,
            entry.passage.heading_path,
            to_i64(entry.passage.start_line)?,
            to_i64(entry.passage.end_line)?,
            entry.passage.text,
        ],
    )?;
    Ok(())
}

fn found_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Found> {
    Ok(Found {
        id: row.get(0)?,
        entry: Entry {
            file: row.get(1)?,
            passage: Passage {
                heading_path: row.get(2)?,
                start_line: row_usize(row, 3)?,
                end_line: row_usize(row, 4)?,
                text: row.get(5)?,
            },
        },
    })
}

/// A count as the signed integer SQLite stores; a value that does not fit is an error.
fn to_i64(n: usize) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Db(format!("the number {n} is too large for the index")))
}

/// A stored line number read back as `usize`; a negative value is a damaged index.
fn row_usize(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<usize> {
    let value: i64 = row.get(column)?;
    usize::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}
