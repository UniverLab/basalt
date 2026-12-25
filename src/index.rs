//! The index: one SQLite file, `.basalt/index.db`, with FTS5 word search and
//! `sqlite-vec` vector search, plus the file records that let `sync` skip what did not change.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

use crate::chunk::Passage;
pub use crate::contract::{Commit, Entry, FileRecord, Found};
use crate::contract::{Counts, FieldSummary, Store};
use crate::error::{Error, Result};
use crate::filter::Filter;
use crate::init::INDEX_DIR;
use crate::migrate::{self, Layout};
use crate::vectors;
use fields::insert_fields;
use rows::{row_opt_usize, row_usize, to_i64};
use rusqlite::types::Value as Sql;

/// File name of the index inside `.basalt/`.
pub const INDEX_FILE: &str = "index.db";

/// Layout version of the index this build writes. Version 3 adds the page columns of PDF
/// passages; version 4 adds the context column, the passage-to-parent link and the parents
/// table; version 5 adds the fields table and the record's `fields_ok`. An older index is upgraded in place (see [`upgrade`]); a newer one is left untouched.
pub const SCHEMA_VERSION: u32 = 5;

/// What `open` says when an older index cannot be upgraded; `sync` then rebuilds it.
const NOT_UPGRADED: &str = "the index format is older and could not be upgraded; run basalt-rag sync to rebuild it from the folder";

/// How long a connection waits for a lock held by another process before it fails.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SCHEMA: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS passages USING fts5(
    file UNINDEXED,
    heading_path,
    start_line UNINDEXED,
    end_line UNINDEXED,
    text,
    text_hash UNINDEXED,
    page_start UNINDEXED,
    page_end UNINDEXED,
    context,
    parent_id UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TABLE IF NOT EXISTS parents (
    id INTEGER PRIMARY KEY,
    file TEXT NOT NULL,
    heading_path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    text TEXT NOT NULL,
    page_start INTEGER,
    page_end INTEGER
);
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    skipped TEXT,
    fields_ok INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS fields (
    file TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    is_list INTEGER NOT NULL,
    text TEXT,
    num
);
CREATE INDEX IF NOT EXISTS fields_by_name ON fields (name, kind, file);
CREATE TABLE IF NOT EXISTS embeddings (
    text_hash TEXT NOT NULL,
    model TEXT NOT NULL,
    vector BLOB NOT NULL,
    PRIMARY KEY (text_hash, model)
);";

/// An open index connection.
pub struct Index {
    conn: Connection,
}

/// Path of the index file for a collection root.
#[must_use]
pub fn index_path(root: &Path) -> PathBuf {
    index_file(&root.join(INDEX_DIR))
}

/// Path of the index file inside a state folder (`.basalt`, or `.basalt/env/NAME`).
#[must_use]
pub fn index_file(state: &Path) -> PathBuf {
    state.join(INDEX_FILE)
}

/// SHA-256 of `bytes`, in lowercase hex.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Index {
    /// Opens the index, creating the file and its tables when they do not exist yet. An
    /// older layout is upgraded first; a newer one fails and is left untouched.
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_in(&root.join(INDEX_DIR))
    }

    /// Like [`Index::open`], for the index kept in the state folder `state`.
    pub fn open_in(state: &Path) -> Result<Self> {
        fs::create_dir_all(state).map_err(|source| Error::Io {
            path: state.to_path_buf(),
            source,
        })?;
        crate::sqlite_ext::register_extension();
        let path = index_file(state);
        let mut conn = Connection::open(&path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        bring_up_to_date(&mut conn, &path)?;
        conn.execute_batch(SCHEMA)?;
        vectors::create_tables(&conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )?;
        Ok(Self { conn })
    }

    /// Opens the index for `sync`, and reports whether it was rebuilt. An older index that
    /// cannot be upgraded is a copy of the folder: it is deleted and built again. A newer
    /// index is never deleted; the call fails instead.
    pub fn open_for_sync(root: &Path) -> Result<(Self, bool)> {
        Self::open_for_sync_in(&root.join(INDEX_DIR))
    }

    /// Like [`Index::open_for_sync`], for the index kept in the state folder `state`.
    pub fn open_for_sync_in(state: &Path) -> Result<(Self, bool)> {
        let path = index_file(state);
        if path.is_file() {
            match file_layout(&path) {
                Ok(Layout::Newer(_)) => return Err(Error::NewerIndex { path }),
                Ok(Layout::Current) => return Ok((Self::open_in(state)?, false)),
                Ok(Layout::Older(_)) => {
                    if let Ok(index) = Self::open_in(state) {
                        return Ok((index, false));
                    }
                }
                Err(_) => {}
            }
            fs::remove_file(&path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?;
            return Ok((Self::open_in(state)?, true));
        }
        Ok((Self::open_in(state)?, false))
    }

    /// Opens an existing index for reading only. It creates nothing and writes nothing, so
    /// `status` can use it. Fails when there is no index, or when the file is not a database.
    pub fn open_read_only(root: &Path) -> Result<Self> {
        Self::open_read_only_in(&root.join(INDEX_DIR))
    }

    /// Like [`Index::open_read_only`], for the index kept in the state folder `state`.
    pub fn open_read_only_in(state: &Path) -> Result<Self> {
        let path = index_file(state);
        if !path.is_file() {
            return Err(Error::Db(format!(
                "there is no index yet at {}",
                path.display()
            )));
        }
        crate::sqlite_ext::register_extension();
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // Reading the schema makes SQLite read the file header, so a damaged file fails here.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        })?;
        Ok(Self { conn })
    }

    /// The layout of this index: current, older, or newer than this build.
    pub fn layout(&self) -> Result<Layout> {
        read_layout(&self.conn)
    }

    /// The passage settings the index was split with, if any were recorded.
    pub fn chunking(&self) -> Result<Option<String>> {
        vectors::stored_meta(&self.conn, vectors::CHUNKING_KEY)
    }

    /// Paths of the files that were read without a skip reason but produced no passages, sorted.
    pub fn empty_files(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT path FROM files WHERE skipped IS NULL
             AND NOT EXISTS (SELECT 1 FROM passages WHERE passages.file = files.path)
             ORDER BY path",
        )?;
        let paths = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(paths)
    }

    /// Opens an index that `sync` has already built, upgrading an older layout in place;
    /// fails when there is none, or when it is newer than this build.
    pub fn open_existing(root: &Path) -> Result<Self> {
        Self::open_existing_in(&root.join(INDEX_DIR))
    }

    /// Like [`Index::open_existing`], for the index kept in the state folder `state`.
    pub fn open_existing_in(state: &Path) -> Result<Self> {
        let path = index_file(state);
        if !path.is_file() {
            return Err(Error::Db(format!(
                "there is no index yet at {}",
                path.display()
            )));
        }
        Self::open_in(state)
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
        tx.execute("DELETE FROM files", [])?;
        tx.execute("DELETE FROM parents", [])?;
        tx.execute("DELETE FROM fields", [])?;
        for (entry, vector) in entries.iter().zip(vectors) {
            let hash = sha256_hex(entry.passage.text.as_bytes());
            insert_passage(&tx, entry, &hash, None)?;
            let bytes = vectors::encode(vector);
            tx.execute(
                "INSERT INTO passage_vectors (rowid, embedding) VALUES (?1, ?2)",
                params![tx.last_insert_rowid(), bytes],
            )?;
            store_vector(&tx, &hash, model, &bytes)?;
        }
        vectors::set_model(&tx, model)?;
        tx.commit()?;
        Ok(())
    }

    /// Applies one sync: drops the files named, adds their passages with the cached
    /// vectors, writes the file records and the model. One transaction, so a failure
    /// leaves the previous index as it was. Every passage needs its vector cached first.
    pub fn commit(&mut self, commit: &Commit) -> Result<()> {
        let tx = self.conn.transaction()?;
        for file in &commit.drop_files {
            drop_file(&tx, file)?;
        }
        for (file, fields) in &commit.fields {
            insert_fields(&tx, file, fields)?;
        }
        let parent_of = insert_parents(&tx, &commit.parents, commit.passages.len())?;
        for ((entry, hash), parent) in commit.passages.iter().zip(parent_of) {
            insert_with_vector(&tx, entry, hash, &commit.model, parent)?;
        }
        for record in &commit.files {
            upsert_file(&tx, record)?;
        }
        vectors::set_model(&tx, &commit.model)?;
        vectors::set_meta(&tx, vectors::CHUNKING_KEY, &commit.chunking)?;
        tx.commit()?;
        Ok(())
    }

    /// Stores vectors for passage texts, keyed by the hash of each text, so that a passage
    /// seen again (after a rename, or after an interrupted sync) is not embedded again.
    pub fn store_vectors(&mut self, model: &str, items: &[(&str, &[f32])]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (hash, vector) in items {
            store_vector(&tx, hash, model, &vectors::encode(vector))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Hashes of the passage texts that already have a vector for `model`.
    pub fn cached_hashes(&self, model: &str) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT text_hash FROM embeddings WHERE model = ?1")?;
        let hashes = stmt
            .query_map(params![model], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        Ok(hashes)
    }

    /// Every file record, as the last sync left them.
    pub fn file_rows(&self) -> Result<Vec<FileRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, size, mtime_ns, sha256, skipped, fields_ok FROM files ORDER BY path",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(FileRecord {
                    path: row.get(0)?,
                    size: row.get(1)?,
                    mtime_ns: row.get(2)?,
                    sha256: row.get(3)?,
                    skipped: row.get(4)?,
                    fields_ok: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The parents with these rowids, in the order given.
    pub fn parents(&self, ids: &[i64]) -> Result<Vec<Found>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, file, heading_path, start_line, end_line, text, page_start, page_end
             FROM parents WHERE id = ?1",
        )?;
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            found.push(stmt.query_row(params![id], found_row)?);
        }
        Ok(found)
    }

    /// The parent of each passage with these rowids, in the order given.
    pub fn parent_ids(&self, ids: &[i64]) -> Result<Vec<Option<i64>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT parent_id FROM passages WHERE rowid = ?1")?;
        let mut parents = Vec::with_capacity(ids.len());
        for id in ids {
            parents.push(stmt.query_row(params![id], |row| row.get(0))?);
        }
        Ok(parents)
    }

    /// Number of passages stored.
    pub fn passage_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM passages", [], |row| row.get(0))?;
        usize::try_from(count).map_err(|_| Error::Db("a negative passage count".to_owned()))
    }

    /// Passages matching an FTS5 expression, best match first, at most `limit`.
    pub fn search(&self, expression: &str, limit: usize) -> Result<Vec<Found>> {
        let mut stmt = self.conn.prepare(
            "SELECT rowid, file, heading_path, start_line, end_line, text, page_start, page_end
             FROM passages WHERE passages MATCH ?1
             ORDER BY bm25(passages) LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![expression, to_i64(limit)?], found_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Passages matching an FTS5 expression and `filter`, best match first, at most `limit`.
    pub fn search_filtered(
        &self,
        expression: &str,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let (clause, mut params) = self.clause_params(filter)?;
        params.insert(0, Sql::Text(expression.to_owned()));
        params.push(Sql::Integer(to_i64(limit)?));
        let sql = format!(
            "SELECT rowid FROM passages WHERE passages MATCH ?{clause}
             ORDER BY bm25(passages) LIMIT ?"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(ids)
    }

    /// Rowids of the `k` passages nearest to `vector` whose passage meets `filter`, nearest
    /// first. Without conditions this is the plain nearest search.
    pub fn nearest_filtered(&self, vector: &[f32], filter: &Filter, k: usize) -> Result<Vec<i64>> {
        if filter.is_empty() {
            return self.nearest(vector, k);
        }
        let (clause, mut params) = self.clause_params(filter)?;
        params.push(Sql::Blob(vectors::encode(vector)));
        params.push(Sql::Integer(to_i64(k)?));
        let sql = format!(
            "SELECT rowid FROM passage_vectors
             WHERE rowid IN (SELECT rowid FROM passages WHERE {})
             ORDER BY vec_distance_L2(embedding, ?) LIMIT ?",
            clause.trim_start_matches(" AND ")
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(ids)
    }

    /// The SQL that keeps the passages `filter` allows, as ` AND (...)`, with its parameters.
    /// Empty when the filter has no conditions.
    fn clause_params(&self, filter: &Filter) -> Result<(String, Vec<Sql>)> {
        if filter.is_empty() {
            return Ok((String::new(), Vec::new()));
        }
        let files = self.file_paths_and_times()?;
        let Some(clause) = filter_sql::translate(filter, &files)? else {
            return Ok((String::new(), Vec::new()));
        };
        Ok((format!(" AND ({})", clause.sql), clause.params))
    }

    fn file_paths_and_times(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare("SELECT path, mtime_ns FROM files")?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, i64)>>>()?;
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
            "SELECT rowid, file, heading_path, start_line, end_line, text, page_start, page_end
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

/// Turns free text into an FTS5 expression: each word is a quoted term, all must match.
/// The tokenizer folds case and accents, so `calibracion` also matches `calibración`.
#[must_use]
pub fn match_expression(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split_whitespace()
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

impl Store for Index {
    fn apply(&mut self, commit: &Commit) -> Result<()> {
        self.commit(commit)
    }

    fn files(&self) -> Result<Vec<FileRecord>> {
        self.file_rows()
    }

    fn search_words(&self, text: &str, filter: &Filter, limit: usize) -> Result<Vec<i64>> {
        let Some(expression) = match_expression(text) else {
            return Ok(Vec::new());
        };
        self.search_filtered(&expression, filter, limit)
    }

    fn search_vector(&self, vector: &[f32], filter: &Filter, limit: usize) -> Result<Vec<i64>> {
        self.nearest_filtered(vector, filter, limit)
    }

    fn fields_summary(&self) -> Result<Vec<FieldSummary>> {
        Index::fields_summary(self)
    }

    fn field_exists(&self, name: &str) -> Result<bool> {
        let found: i64 = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM fields WHERE name = ?1)",
            params![name],
            |row| row.get(0),
        )?;
        Ok(found != 0)
    }

    fn unreadable_count(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM files WHERE skipped IS NULL AND fields_ok = 0",
            [],
            |row| row.get(0),
        )?;
        usize::try_from(count).map_err(|_| Error::Db("a negative count".to_owned()))
    }

    fn passages(&self, ids: &[i64]) -> Result<Vec<Found>> {
        Index::passages(self, ids)
    }

    fn parents(&self, ids: &[i64]) -> Result<Vec<Found>> {
        Index::parents(self, ids)
    }

    fn parent_ids(&self, ids: &[i64]) -> Result<Vec<Option<i64>>> {
        Index::parent_ids(self, ids)
    }

    fn cached_hashes(&self, model: &str) -> Result<HashSet<String>> {
        Index::cached_hashes(self, model)
    }

    fn store_vectors(&mut self, model: &str, items: &[(&str, &[f32])]) -> Result<()> {
        Index::store_vectors(self, model, items)
    }

    fn meta_get(&self, key: &str) -> Result<Option<String>> {
        vectors::stored_meta(&self.conn, key)
    }

    fn meta_set(&mut self, key: &str, value: &str) -> Result<()> {
        vectors::set_meta(&self.conn, key, value)
    }

    fn counts(&self) -> Result<Counts> {
        let files: i64 = self
            .conn
            .query_row("SELECT count(*) FROM files", [], |row| row.get(0))?;
        Ok(Counts {
            files: usize::try_from(files)
                .map_err(|_| Error::Db("a negative file count".to_owned()))?,
            passages: self.passage_count()?,
        })
    }

    fn layout(&self) -> Result<Layout> {
        Index::layout(self)
    }

    fn empty_files(&self) -> Result<Vec<String>> {
        Index::empty_files(self)
    }
}

/// Reads the layout of the index behind `conn`. Reads only; nothing is written.
fn read_layout(conn: &Connection) -> Result<Layout> {
    let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
    let has_meta: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
        [],
        |row| row.get(0),
    )?;
    let recorded: Option<String> = if has_meta == 0 {
        None
    } else {
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()?
    };
    Ok(migrate::classify(
        tables == 0,
        has_meta != 0,
        recorded.as_deref(),
    ))
}

/// The layout of the index file at `path`, read without changing it.
fn file_layout(path: &Path) -> Result<Layout> {
    let conn = Connection::open(path)?;
    read_layout(&conn)
}

/// Brings an index opened on `conn` to the current layout. A newer layout is refused; an
/// older one is upgraded, and an upgrade that fails is reported as such.
fn bring_up_to_date(conn: &mut Connection, path: &Path) -> Result<()> {
    match read_layout(conn)? {
        Layout::Current => Ok(()),
        Layout::Newer(_) => Err(Error::NewerIndex {
            path: path.to_path_buf(),
        }),
        Layout::Older(from) => {
            upgrade(conn, from.unwrap_or(0)).map_err(|_| Error::Db(NOT_UPGRADED.to_owned()))
        }
    }
}

/// Upgrades an index from layout `from` to the current one, one step at a time. Each step
/// and the version change it makes are one transaction, so an interrupted upgrade keeps the
/// layout it had. Fails when a step does not exist.
fn upgrade(conn: &mut Connection, from: u32) -> Result<()> {
    let mut version = from;
    while version < SCHEMA_VERSION {
        let sql = migrate::step_sql(version)
            .ok_or_else(|| Error::Db(format!("there is no upgrade from format {version}")))?;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            params![(version + 1).to_string()],
        )?;
        tx.commit()?;
        version += 1;
    }
    Ok(())
}

fn store_vector(tx: &Transaction<'_>, hash: &str, model: &str, bytes: &[u8]) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO embeddings (text_hash, model, vector) VALUES (?1, ?2, ?3)",
        params![hash, model, bytes],
    )?;
    Ok(())
}

/// Removes a file's passages, their vectors and its record.
fn drop_file(tx: &Transaction<'_>, file: &str) -> Result<()> {
    tx.execute("DELETE FROM parents WHERE file = ?1", params![file])?;
    tx.execute("DELETE FROM fields WHERE file = ?1", params![file])?;
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT rowid FROM passages WHERE file = ?1")?;
        let ids = stmt
            .query_map(params![file], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids
    };
    for id in ids {
        tx.execute("DELETE FROM passage_vectors WHERE rowid = ?1", params![id])?;
    }
    tx.execute("DELETE FROM passages WHERE file = ?1", params![file])?;
    tx.execute("DELETE FROM files WHERE path = ?1", params![file])?;
    Ok(())
}

fn upsert_file(tx: &Transaction<'_>, record: &FileRecord) -> Result<()> {
    tx.execute(
        "INSERT INTO files (path, size, mtime_ns, sha256, skipped, fields_ok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(path) DO UPDATE SET size = excluded.size, mtime_ns = excluded.mtime_ns,
             sha256 = excluded.sha256, skipped = excluded.skipped, fields_ok = excluded.fields_ok",
        params![
            record.path,
            record.size,
            record.mtime_ns,
            record.sha256,
            record.skipped,
            record.fields_ok
        ],
    )?;
    Ok(())
}

/// Adds a passage and its vector, which must already be in the cache.
fn insert_with_vector(
    tx: &Transaction<'_>,
    entry: &Entry,
    hash: &str,
    model: &str,
    parent: Option<i64>,
) -> Result<()> {
    insert_passage(tx, entry, hash, parent)?;
    let id = tx.last_insert_rowid();
    let bytes: Vec<u8> = tx
        .query_row(
            "SELECT vector FROM embeddings WHERE text_hash = ?1 AND model = ?2",
            params![hash, model],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            Error::Internal(format!(
                "no vector is cached for a passage of {}",
                entry.file
            ))
        })?;
    tx.execute(
        "INSERT INTO passage_vectors (rowid, embedding) VALUES (?1, ?2)",
        params![id, bytes],
    )?;
    Ok(())
}

fn insert_passage(
    tx: &Transaction<'_>,
    entry: &Entry,
    hash: &str,
    parent: Option<i64>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO passages
         (file, heading_path, start_line, end_line, text, text_hash, page_start, page_end,
          context, parent_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            entry.file,
            entry.passage.heading_path,
            to_i64(entry.passage.start_line)?,
            to_i64(entry.passage.end_line)?,
            entry.passage.text,
            hash,
            entry.passage.page_start.map(to_i64).transpose()?,
            entry.passage.page_end.map(to_i64).transpose()?,
            entry.context,
            parent,
        ],
    )?;
    Ok(())
}

/// Stores the parents and returns, for each of the `count` passages, the rowid of its parent.
/// A passage in no parent gets `None`.
fn insert_parents(
    tx: &Transaction<'_>,
    parents: &[(Entry, Vec<usize>)],
    count: usize,
) -> Result<Vec<Option<i64>>> {
    let mut parent_of = vec![None; count];
    for (parent, members) in parents {
        tx.execute(
            "INSERT INTO parents
             (file, heading_path, start_line, end_line, text, page_start, page_end)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                parent.file,
                parent.passage.heading_path,
                to_i64(parent.passage.start_line)?,
                to_i64(parent.passage.end_line)?,
                parent.passage.text,
                parent.passage.page_start.map(to_i64).transpose()?,
                parent.passage.page_end.map(to_i64).transpose()?,
            ],
        )?;
        let id = tx.last_insert_rowid();
        for &member in members {
            if let Some(slot) = parent_of.get_mut(member) {
                *slot = Some(id);
            }
        }
    }
    Ok(parent_of)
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
                page_start: row_opt_usize(row, 6)?,
                page_end: row_opt_usize(row, 7)?,
                text: row.get(5)?,
            },
            context: String::new(),
        },
    })
}

mod cache_rows;
pub use cache_rows::CacheRows;
mod fields;
mod filter_sql;
mod rows;
