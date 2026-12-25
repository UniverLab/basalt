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
    /// A layout from a newer Basalt, which this build must leave alone.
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
