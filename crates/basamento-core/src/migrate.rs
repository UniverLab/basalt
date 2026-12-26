//! The layouts of the index file and the SQL of the steps that upgrade an older one to the
//! layout this build writes. This module holds no database calls: the index (`index.rs`)
//! reads the layout and runs the steps, so the SQLite crate stays in the store.

use crate::index::SCHEMA_VERSION;

/// What an index file holds, read before anything else touches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The layout this build writes. An empty file has it too: it is about to get it.
    Current,
    /// An older layout, with its version; `None` when the file records no readable version.
    Older(Option<u32>),
    /// A layout from a newer Basamento, which this build must leave alone.
    Newer(u32),
}

/// Classifies an index from what its file holds: whether it has no tables at all, whether it
/// has a `meta` table, and the version it records there.
#[must_use]
pub fn classify(empty: bool, has_meta: bool, recorded: Option<&str>) -> Layout {
    if empty {
        return Layout::Current;
    }
    if !has_meta {
        return Layout::Older(None);
    }
    match recorded.map(str::parse::<u32>) {
        Some(Ok(version)) if version == SCHEMA_VERSION => Layout::Current,
        Some(Ok(version)) if version > SCHEMA_VERSION => Layout::Newer(version),
        Some(Ok(version)) => Layout::Older(Some(version)),
        _ => Layout::Older(None),
    }
}

/// The SQL that upgrades layout `version` to `version + 1`, if there is one.
#[must_use]
pub fn step_sql(version: u32) -> Option<&'static str> {
    match version {
        2 => Some(V2_TO_V3),
        3 => Some(V3_TO_V4),
        4 => Some(V4_TO_V5),
        _ => None,
    }
}

/// Version 2 to 3: passages gain the page columns of PDF passages. The rows are copied as
/// they are, with their rowids, so the vectors that share those rowids still match.
const V2_TO_V3: &str = "CREATE VIRTUAL TABLE passages_v3 USING fts5(
    file UNINDEXED,
    heading_path,
    start_line UNINDEXED,
    end_line UNINDEXED,
    text,
    text_hash UNINDEXED,
    page_start UNINDEXED,
    page_end UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);
INSERT INTO passages_v3 (rowid, file, heading_path, start_line, end_line, text, text_hash)
    SELECT rowid, file, heading_path, start_line, end_line, text, text_hash FROM passages;
DROP TABLE passages;
ALTER TABLE passages_v3 RENAME TO passages;";

/// Version 4 to 5: the fields of the YAML block are stored in their own table, and a file
/// records whether its block could be read. Every file's record is marked as changed and its
/// hash cleared, so the next sync reads each file again and fills the table. Until then the
/// files count as readable: `fields_ok` starts at 1, so `status` does not report them.
const V4_TO_V5: &str = "CREATE TABLE IF NOT EXISTS fields (
    file TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    is_list INTEGER NOT NULL,
    text TEXT,
    num
);
CREATE INDEX IF NOT EXISTS fields_by_name ON fields (name, kind, file);
ALTER TABLE files ADD COLUMN fields_ok INTEGER NOT NULL DEFAULT 1;
UPDATE files SET mtime_ns = -1, sha256 = '';";

/// Version 3 to 4: passages gain the context column and the link to their parent, and the
/// parents table is created. The passage rows are copied with their rowids, so their vectors
/// still match; the new columns start empty, and no parent is made until a sync makes them.
const V3_TO_V4: &str = "CREATE VIRTUAL TABLE passages_v4 USING fts5(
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
INSERT INTO passages_v4 (rowid, file, heading_path, start_line, end_line, text, text_hash,
    page_start, page_end)
    SELECT rowid, file, heading_path, start_line, end_line, text, text_hash,
    page_start, page_end FROM passages;
DROP TABLE passages;
ALTER TABLE passages_v4 RENAME TO passages;
CREATE TABLE IF NOT EXISTS parents (
    id INTEGER PRIMARY KEY,
    file TEXT NOT NULL,
    heading_path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    text TEXT NOT NULL,
    page_start INTEGER,
    page_end INTEGER
);";
