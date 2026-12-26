//! Upgrades of the index file between layouts, in temporary folders: an older index is
//! upgraded in place, one that cannot be upgraded is rebuilt by `sync`, and a newer one is
//! refused and left untouched.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::fs;
use std::path::Path;

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::DIMENSIONS;
use basalt_rag_core::index::{index_path, Index};
use basalt_rag_core::vectors::encode;
use basalt_rag_core::{init, query, sync_with, Error, Mode};
use rusqlite::{params, Connection};
use tempfile::TempDir;

/// The passages table of layout 2, as Basalt wrote it before the page columns.
const V2_PASSAGES: &str = "CREATE VIRTUAL TABLE passages USING fts5(
    file UNINDEXED,
    heading_path,
    start_line UNINDEXED,
    end_line UNINDEXED,
    text,
    text_hash UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);";

/// The other tables of layout 2, which layout 3 keeps as they are.
const V2_OTHER: &str = "CREATE TABLE files (
    path TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    skipped TEXT
);
CREATE TABLE embeddings (
    text_hash TEXT NOT NULL,
    model TEXT NOT NULL,
    vector BLOB NOT NULL,
    PRIMARY KEY (text_hash, model)
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);";

/// A vector with a single 1.0 at `axis`.
#[cfg(test)]
fn axis(axis: usize) -> Vec<f32> {
    (0..DIMENSIONS)
        .map(|i| if i == axis { 1.0 } else { 0.0 })
        .collect()
}

/// A collection with a `notes` folder holding one plain text file.
#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    fs::write(
        dir.path().join("notes/lathe.txt"),
        "The lathe needs a new belt.\n",
    )
    .expect("note written");
    dir
}

/// Writes an index in layout 2, replacing any index there is. With `with_passages`, it holds
/// one passage ("calibration", vector on axis 0); without, it has no passages table at all.
#[cfg(test)]
fn write_v2(root: &Path, with_passages: bool) {
    basalt_rag_core::sqlite_ext::register_extension();
    let path = index_path(root);
    fs::create_dir_all(root.join(".basalt")).expect("index folder");
    if path.exists() {
        fs::remove_file(&path).expect("old index removed");
    }
    let conn = Connection::open(&path).expect("index file opens");
    if with_passages {
        conn.execute_batch(V2_PASSAGES).expect("passages table");
    }
    conn.execute_batch(V2_OTHER).expect("other tables");
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE passage_vectors USING vec0(embedding float[{DIMENSIONS}]);"
    ))
    .expect("vector table");
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('schema_version', '2')",
        [],
    )
    .expect("version recorded");
    if with_passages {
        conn.execute(
            "INSERT INTO passages (file, heading_path, start_line, end_line, text, text_hash)
             VALUES ('notes/a.md', 'Lab', 1, 3, 'calibration of the lathe', 'h1')",
            [],
        )
        .expect("passage stored");
        conn.execute(
            "INSERT INTO passage_vectors (rowid, embedding) VALUES (1, ?1)",
            params![encode(&axis(0))],
        )
        .expect("vector stored");
    }
}

/// The schema version the index file records, read straight from the file.
#[cfg(test)]
fn stored_version(root: &Path) -> String {
    Connection::open(index_path(root))
        .expect("index file opens")
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("version recorded")
}

#[test]
fn an_older_index_is_upgraded_in_place_and_keeps_its_passages() {
    let dir = collection();
    write_v2(dir.path(), true);
    let index = Index::open_existing(dir.path()).expect("older index upgrades");
    let found = index.search("calibration", 5).expect("search");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].entry.passage.page_start, None);
    assert_eq!(found[0].entry.passage.page_end, None);
    // The vector kept the rowid of its passage, so it is still found.
    assert_eq!(
        index.nearest(&axis(0), 1).expect("nearest"),
        vec![found[0].id]
    );
    // The upgrade adds the parent link empty: nothing is a parent until a sync makes one.
    assert_eq!(
        index.parent_ids(&[found[0].id]).expect("parent ids"),
        vec![None]
    );
    // Before the next sync no file is known to have an unreadable block: the upgrade must not
    // make status report every file as one.
    assert_eq!(
        basalt_rag_core::contract::Store::unreadable_count(&index).expect("count"),
        0
    );
    drop(index);
    assert_eq!(stored_version(dir.path()), "5");
}

#[test]
fn sync_rebuilds_an_older_index_that_cannot_be_upgraded() {
    let dir = collection();
    write_v2(dir.path(), false);
    let report = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    assert!(report.rebuilt);
    assert_eq!(report.passages, 1);
    assert_eq!(stored_version(dir.path()), "5");
    let found = Index::open_existing(dir.path())
        .expect("index exists")
        .search("lathe", 5)
        .expect("search");
    let files: Vec<String> = found.into_iter().map(|hit| hit.entry.file).collect();
    assert_eq!(files, vec!["notes/lathe.txt"]);
}

#[test]
fn an_older_index_that_cannot_be_upgraded_fails_for_queries_and_stays_as_it_was() {
    let dir = collection();
    write_v2(dir.path(), false);
    let Err(err) = Index::open_existing(dir.path()) else {
        panic!("an index without passages must not open");
    };
    assert!(err.to_string().contains("could not be upgraded"), "{err}");
    assert_eq!(stored_version(dir.path()), "2");
}

#[test]
fn a_newer_index_is_refused_by_every_command_and_left_untouched() {
    let dir = collection();
    write_v2(dir.path(), true);
    Connection::open(index_path(dir.path()))
        .expect("index file opens")
        .execute(
            "UPDATE meta SET value = '6' WHERE key = 'schema_version'",
            [],
        )
        .expect("version changed");
    let before = fs::read(index_path(dir.path())).expect("index bytes");

    let Err(err) = Index::open_existing(dir.path()) else {
        panic!("a newer index must not open");
    };
    assert!(matches!(err, Error::NewerIndex { .. }), "{err}");
    assert!(err.to_string().contains("Update basalt-rag"), "{err}");

    let Err(err) = Index::open(dir.path()) else {
        panic!("a newer index must not open");
    };
    assert!(err.to_string().contains("Update basalt-rag"), "{err}");

    let Err(err) = Index::open_for_sync(dir.path()) else {
        panic!("a newer index must not be deleted for sync");
    };
    assert!(err.to_string().contains("Update basalt-rag"), "{err}");

    let Err(err) = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}) else {
        panic!("sync must refuse a newer index");
    };
    assert!(err.to_string().contains("Update basalt-rag"), "{err}");

    let Err(err) = query(dir.path(), "calibration", Mode::Words, 5, None) else {
        panic!("query must refuse a newer index");
    };
    assert!(err.to_string().contains("Update basalt-rag"), "{err}");

    assert_eq!(
        fs::read(index_path(dir.path())).expect("index bytes"),
        before
    );
}
