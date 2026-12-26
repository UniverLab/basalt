//! The `Store` contract suite.

use basalt_rag_core::chunk::Passage;
use basalt_rag_core::contract::{Counts, Store, WordRule};
use basalt_rag_core::embed::DIMENSIONS;
use basalt_rag_core::filter::{self, Filter, Value};
use basalt_rag_core::frontmatter::Field;
use basalt_rag_core::index::{sha256_hex, Commit, Entry, FileRecord, Index};
use basalt_rag_core::migrate::Layout;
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
    fill_with(store, file, text, axis, Vec::new());
}

/// Like [`fill`], with the fields of the file's YAML block.
pub fn fill_with(store: &mut dyn Store, file: &str, text: &str, axis: usize, fields: Vec<Field>) {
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
        fields_ok: true,
    };
    store
        .apply(&Commit {
            parents: Vec::new(),
            drop_files: vec![file.to_owned()],
            passages: vec![(entry, hash)],
            files: vec![record],
            fields: vec![(file.to_owned(), fields)],
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
}

fn field(name: &str, values: Vec<Value>) -> Field {
    Field {
        name: name.to_owned(),
        list: values.len() > 1,
        values,
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// Every operator of `--where`, on both searches: the words search and the meaning search give
/// the same files, and a field that no document has gives none.
pub fn check_filters(store: &mut dyn Store) {
    fill_with(
        store,
        "f1.md",
        "omega one",
        2,
        vec![
            field("status", vec![text("open")]),
            field("count", vec![Value::Num(3.0)]),
            field("tags", vec![text("rust"), text("notes")]),
            field("done", vec![Value::Bool(true)]),
        ],
    );
    fill_with(
        store,
        "f2.md",
        "omega two",
        3,
        vec![
            field("status", vec![text("closed")]),
            field("count", vec![Value::Num(10.0)]),
            field("done", vec![Value::Bool(false)]),
        ],
    );
    fill(store, "f3.md", "omega three", 4);
    let cases: [(&str, &[&str]); 13] = [
        ("path = \"f1.md\"", &["f1.md"]),
        ("path ~ \"f*.md\"", &["f1.md", "f2.md", "f3.md"]),
        (
            "ext = md and path ~ \"f*.md\"",
            &["f1.md", "f2.md", "f3.md"],
        ),
        ("status = \"open\"", &["f1.md"]),
        ("status != \"open\"", &["f2.md"]),
        ("count >= 5", &["f2.md"]),
        ("count <= 3", &["f1.md"]),
        ("count != 3", &["f2.md"]),
        ("done = true", &["f1.md"]),
        ("tags has \"rust\"", &["f1.md"]),
        ("tags = \"rust\"", &[]),
        ("meta.missing = \"x\"", &[]),
        ("status = \"open\" and count <= 3", &["f1.md"]),
    ];
    for (where_text, expected) in cases {
        let filter: Filter = filter::parse(where_text).expect("the condition parses");
        let words = store
            .search_words("omega", WordRule::EveryWord, &filter, 10)
            .unwrap();
        let meaning = store.search_vector(&unit(0), &filter, 10).unwrap();
        for ids in [words, meaning] {
            let mut files: Vec<String> = store
                .passages(&ids)
                .unwrap()
                .into_iter()
                .map(|found| found.entry.file)
                .collect();
            files.sort();
            assert_eq!(files, expected, "{where_text}");
        }
    }
    assert!(store.field_exists("status").unwrap());
    assert!(!store.field_exists("missing").unwrap());
}

/// Runs the `Store` contract against `store`, which must start empty.
pub fn check_store(store: &mut dyn Store) {
    assert_eq!(store.counts().unwrap(), Counts::default());
    assert!(store.files().unwrap().is_empty());
    assert_eq!(store.meta_get("missing").unwrap(), None);
    assert!(store
        .search_words("alpha", WordRule::EveryWord, &Filter::default(), 10)
        .unwrap()
        .is_empty());
    assert!(store
        .search_words("   ", WordRule::EveryWord, &Filter::default(), 10)
        .unwrap()
        .is_empty());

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

    let words = store
        .search_words("alpha", WordRule::EveryWord, &Filter::default(), 10)
        .unwrap();
    assert_eq!(words.len(), 1, "one passage has the word alpha");
    assert_eq!(store.passages(&words).unwrap()[0].entry.file, "a.md");

    // Any-word search finds a passage that holds only one of the words; every-word search
    // needs all of them, so it finds none. `zeta` is in no passage.
    let any = store
        .search_words("alpha zeta", WordRule::AnyWord, &Filter::default(), 10)
        .unwrap();
    assert_eq!(any.len(), 1, "a.md holds alpha, one of the two words");
    assert_eq!(store.passages(&any).unwrap()[0].entry.file, "a.md");
    let every = store
        .search_words("alpha zeta", WordRule::EveryWord, &Filter::default(), 10)
        .unwrap();
    assert!(every.is_empty(), "no passage holds both words");
    // Text that looks like query syntax is searched as words under both rules.
    for rule in [WordRule::AnyWord, WordRule::EveryWord] {
        let syntax = "alpha\" AND NEAR(*) -gamma (";
        assert!(store
            .search_words(syntax, rule, &Filter::default(), 10)
            .is_ok());
    }

    let nearest = store
        .search_vector(&unit(1), &Filter::default(), 1)
        .unwrap();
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
            fields: Vec::new(),
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
    assert!(store
        .search_words("alpha", WordRule::EveryWord, &Filter::default(), 10)
        .unwrap()
        .is_empty());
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
            fields: Vec::new(),
            model: MODEL.to_owned(),
            chunking: "contract".to_owned(),
        })
        .unwrap();
    assert_eq!(store.empty_files().unwrap(), ["empty.md"]);
    assert_eq!(store.counts().unwrap().files, 3);

    check_filters(store);
}

/// A file record for `path` with no content; `skipped` gives the reason it was skipped.
fn file_record(path: &str, skipped: Option<&str>) -> FileRecord {
    FileRecord {
        path: path.to_owned(),
        size: 0,
        mtime_ns: 1,
        sha256: sha256_hex(path.as_bytes()),
        skipped: skipped.map(str::to_owned),
        fields_ok: true,
    }
}

#[test]
fn the_sqlite_index_meets_the_store_contract() {
    let dir = TempDir::new().unwrap();
    let mut index = Index::open(dir.path()).unwrap();
    check_store(&mut index);
}
