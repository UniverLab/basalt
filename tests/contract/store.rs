//! The `Store` contract suite.

use basalt_rag::chunk::Passage;
use basalt_rag::contract::{Counts, Store};
use basalt_rag::embed::DIMENSIONS;
use basalt_rag::index::{sha256_hex, Commit, Entry, FileRecord, Index};
use basalt_rag::migrate::Layout;
use tempfile::TempDir;

/// Model name the suite stores its vectors under.
pub const MODEL: &str = "contract-model";

/// A vector of the model's length with a 1 on `axis` and 0 elsewhere.
pub fn unit(axis: usize) -> Vec<f32> {
    let mut vector = vec![0.0; DIMENSIONS];
    vector[axis] = 1.0;
    vector
}

/// Stores one file with one passage `text`, whose vector points along `axis`.
pub fn fill(store: &mut dyn Store, file: &str, text: &str, axis: usize) {
    let hash = sha256_hex(text.as_bytes());
    store
        .store_vectors(MODEL, &[(hash.as_str(), unit(axis).as_slice())])
        .unwrap();
    let entry = Entry {
        file: file.to_owned(),
        passage: Passage {
            heading_path: String::new(),
            start_line: 1,
            end_line: 1,
            page_start: None,
            page_end: None,
            text: text.to_owned(),
        },
        context: String::new(),
    };
    let record = FileRecord {
        path: file.to_owned(),
        size: i64::try_from(text.len()).unwrap(),
        mtime_ns: 1,
        sha256: sha256_hex(file.as_bytes()),
        skipped: None,
    };
    store
        .apply(&Commit {
            parents: Vec::new(),
            drop_files: vec![file.to_owned()],
            passages: vec![(entry, hash)],
            files: vec![record],
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
}

/// Runs the `Store` contract against `store`, which must start empty.
pub fn check_store(store: &mut dyn Store) {
    assert_eq!(store.counts().unwrap(), Counts::default());
    assert!(store.files().unwrap().is_empty());
    assert_eq!(store.meta_get("missing").unwrap(), None);
    assert!(store.search_words("alpha", 10).unwrap().is_empty());
    assert!(store.search_words("   ", 10).unwrap().is_empty());

    fill(store, "a.md", "alpha beta", 0);
    fill(store, "b.md", "gamma delta", 1);
    assert_eq!(
        store.counts().unwrap(),
        Counts {
            files: 2,
            passages: 2
        }
    );
    let paths: Vec<String> = store
        .files()
        .unwrap()
        .into_iter()
        .map(|record| record.path)
        .collect();
    assert_eq!(paths, ["a.md", "b.md"]);

    let words = store.search_words("alpha", 10).unwrap();
    assert_eq!(words.len(), 1, "one passage has the word alpha");
    assert_eq!(store.passages(&words).unwrap()[0].entry.file, "a.md");

    let nearest = store.search_vector(&unit(1), 1).unwrap();
    assert_eq!(nearest.len(), 1);
    assert_eq!(store.passages(&nearest).unwrap()[0].entry.file, "b.md");

    let hashes = store.cached_hashes(MODEL).unwrap();
    assert!(hashes.contains(&sha256_hex(b"alpha beta")));
    assert!(store.cached_hashes("another-model").unwrap().is_empty());

    store.meta_set("probe", "one").unwrap();
    store.meta_set("probe", "two").unwrap();
    assert_eq!(store.meta_get("probe").unwrap().as_deref(), Some("two"));

    // Dropping a file removes its passages: the words are no longer found.
    store
        .apply(&Commit {
            parents: Vec::new(),
            drop_files: vec!["a.md".to_owned()],
            passages: Vec::new(),
            files: Vec::new(),
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
    assert!(store.search_words("alpha", 10).unwrap().is_empty());
    assert_eq!(store.counts().unwrap().passages, 1);

    // A fresh store has the layout this build writes.
    assert!(matches!(store.layout().unwrap(), Layout::Current));

    // A read file with no passages is listed as empty; a skipped file is not, because it was
    // never read.
    store
        .apply(&Commit {
            parents: Vec::new(),
            drop_files: Vec::new(),
            passages: Vec::new(),
            files: vec![
                file_record("empty.md", None),
                file_record("skip.pdf", Some("scanned: no text layer")),
            ],
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
    assert_eq!(store.empty_files().unwrap(), ["empty.md"]);
    assert_eq!(store.counts().unwrap().files, 3);
}

/// A file record for `path` with no content; `skipped` gives the reason it was skipped.
fn file_record(path: &str, skipped: Option<&str>) -> FileRecord {
    FileRecord {
        path: path.to_owned(),
        size: 0,
        mtime_ns: 1,
        sha256: sha256_hex(path.as_bytes()),
        skipped: skipped.map(str::to_owned),
    }
}

#[test]
fn the_sqlite_index_meets_the_store_contract() {
    let dir = TempDir::new().unwrap();
    let mut index = Index::open(dir.path()).unwrap();
    check_store(&mut index);
}
