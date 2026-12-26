//! The `Store` contract against a live Postgres with the `vector` extension. Built only with
//! `--features live-stores`; CI runs it with a service container. The address comes from
//! BASALT_TEST_PG_URL. Each test works in a schema of its own, dropped when the test ends.
#![cfg(feature = "live-stores")]

#[cfg(test)]
#[path = "contract/store.rs"]
mod suite;

use std::error::Error as StdError;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use basalt_rag_core::collections;
use basalt_rag_core::contract::{Store, WordRule};
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::{Embedder, DIMENSIONS};
use basalt_rag_core::error::Error;
use basalt_rag_core::eval;
use basalt_rag_core::filter::Filter;
use basalt_rag_core::index::index_file;
use basalt_rag_core::init::state_dir;
use basalt_rag_core::pgstore::PgStore;
use basalt_rag_core::registry::Registry;
use basalt_rag_core::status::{status_in, Verdict};
use basalt_rag_core::{sync_with, Mode};
use postgres::config::Host;
use postgres::{Client, NoTls};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn StdError>>;

const URL_VAR: &str = "BASALT_TEST_PG_URL";

/// One test at a time prepares its tables.
static PREPARE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn url() -> Result<String, Box<dyn StdError>> {
    std::env::var(URL_VAR)
        .map_err(|_| format!("{URL_VAR} must name a Postgres with the vector extension").into())
}

/// A schema of its own for one test. Dropped when the test ends, pass or fail.
struct Schema(String);

impl Schema {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self(format!("live_{tag}_{nanos}"))
    }
}

impl Drop for Schema {
    fn drop(&mut self) {
        let Ok(address) = url() else {
            return;
        };
        if let Ok(mut client) = Client::connect(&address, NoTls) {
            let _ = client.batch_execute(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.0));
        }
    }
}

/// A store for `collection` in the test's schema, with its tables prepared.
fn open(schema: &Schema, collection: &str) -> Result<PgStore, Box<dyn StdError>> {
    let store = PgStore::connect(&url()?, &schema.0, collection, "exact")?;
    // Tests run in parallel and `CREATE EXTENSION IF NOT EXISTS` races with itself on one
    // database, so the preparing is done one test at a time.
    let _turn = PREPARE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store.prepare(DIMENSIONS)?;
    Ok(store)
}

#[test]
fn the_postgres_store_meets_the_store_contract() -> TestResult {
    let schema = Schema::new("contract");
    let mut store = open(&schema, "contract")?;
    suite::check_store(&mut store);
    Ok(())
}

#[test]
fn the_filters_of_the_contract_hold_in_postgres() -> TestResult {
    let schema = Schema::new("filters");
    let mut store = open(&schema, "filters")?;
    suite::check_filters(&mut store);
    Ok(())
}

#[test]
fn collections_in_one_schema_do_not_mix() {
    let schema = Schema::new("apart");
    let mut team = open(&schema, "team").expect("the store opens");
    let mut home = open(&schema, "home").expect("the store opens");
    suite::fill(&mut team, "team-only.md", "alpha beta", 0);
    suite::fill(&mut home, "home-only.md", "gamma delta", 1);

    let team_paths: Vec<String> = team.files().unwrap().into_iter().map(|f| f.path).collect();
    let home_paths: Vec<String> = home.files().unwrap().into_iter().map(|f| f.path).collect();
    assert_eq!(team_paths, ["team-only.md"]);
    assert_eq!(home_paths, ["home-only.md"]);
    assert_eq!(team.counts().unwrap().passages, 1);
    assert_eq!(home.counts().unwrap().passages, 1);
    let none = Filter::default();
    assert!(home
        .search_words("alpha", WordRule::EveryWord, &none, 10)
        .unwrap()
        .is_empty());
}

#[test]
fn a_second_writer_of_one_collection_is_busy_and_another_collection_is_not() {
    let schema = Schema::new("busy");
    let first = open(&schema, "notes").expect("the store opens");
    first.lock_writer().expect("the first writer gets the lock");

    let second = open(&schema, "notes").expect("the store opens");
    assert!(matches!(second.lock_writer(), Err(Error::Busy)));

    let other = open(&schema, "other").expect("the store opens");
    other
        .lock_writer()
        .expect("another collection has its own lock");
}

#[test]
fn a_folder_with_another_id_is_refused_under_the_same_key() {
    let schema = Schema::new("identity");
    let first_dir = TempDir::new().unwrap();
    let second_dir = TempDir::new().unwrap();
    let mut first = open(&schema, "notes").expect("the store opens");
    first
        .adopt_collection_id(&first_dir.path().join("collection.id"))
        .expect("the first folder takes the key");

    let foreign = second_dir.path().join("collection.id");
    fs::write(&foreign, "0123456789abcdef0123456789abcdef\n").unwrap();
    let mut second = open(&schema, "notes").expect("the store opens");
    let err = second
        .adopt_collection_id(&foreign)
        .expect_err("a different id must be refused");
    assert!(err.to_string().contains("[store] collection"), "{err}");
}

#[test]
fn the_store_reports_its_connection_extension_and_table_size() {
    let schema = Schema::new("report");
    let store = open(&schema, "notes").expect("the store opens");
    let lines = store.report().expect("the report is read");
    let labels: Vec<&str> = lines.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "connection",
            "schema",
            "vector extension",
            "collection size"
        ]
    );
    assert_ne!(lines[2].1, "not installed");
    assert!(
        !lines[0].1.contains("://"),
        "the connection shows no address scheme"
    );
}

#[test]
fn a_bad_address_never_repeats_its_password() {
    let Err(err) = PgStore::connect(
        "postgres://user:hunter2-secret@127.0.0.1:1/none",
        "live_none",
        "notes",
        "exact",
    ) else {
        panic!("nothing listens on port 1");
    };
    assert!(!err.to_string().contains("hunter2-secret"), "{err}");
}

/// The live server's address with a password that is wrong on purpose.
fn wrong_password_url() -> Result<String, Box<dyn StdError>> {
    let config: postgres::Config = url()?.parse()?;
    let Some(Host::Tcp(host)) = config.get_hosts().first().cloned() else {
        return Err(format!("{URL_VAR} must name a TCP host").into());
    };
    let port = config.get_ports().first().copied().unwrap_or(5432);
    let database = config.get_dbname().unwrap_or("postgres");
    Ok(format!(
        "postgres://nobody_here:hunter2-secret@{host}:{port}/{database}"
    ))
}

#[test]
fn a_wrong_password_is_refused_without_the_password_or_the_address() -> TestResult {
    let address = wrong_password_url()?;
    let Err(err) = PgStore::connect(&address, "live_password", "notes", "exact") else {
        return Err("a wrong password must not connect".into());
    };
    let text = err.to_string();
    assert!(
        text.contains("SQLSTATE"),
        "the server's words are shown: {text}"
    );
    assert!(!text.contains("hunter2-secret"), "{text}");
    assert!(!text.contains(&address), "{text}");
    Ok(())
}

/// A folder of two notes, and a `basalt.toml` that keeps its collection `e2e` in `schema`.
fn shared_folder(schema: &str) -> Result<TempDir, Box<dyn StdError>> {
    let folder = TempDir::new()?;
    let root = folder.path();
    fs::write(
        root.join("basalt.toml"),
        format!(
            "[store]\ntype = \"pgvector\"\nurl_env = \"{URL_VAR}\"\nschema = \"{schema}\"\ncollection = \"e2e\"\n"
        ),
    )?;
    fs::create_dir_all(root.join("notes"))?;
    fs::write(root.join("notes/lathe.md"), "The lathe needs a new belt.\n")?;
    fs::write(root.join("notes/kiln.md"), "The kiln holds forty bricks.\n")?;
    Ok(folder)
}

#[test]
fn a_collection_runs_on_postgres_without_an_index_file() -> TestResult {
    let schema = Schema::new("e2e");
    let folder = shared_folder(&schema.0)?;
    let root = folder.path();
    let mut embedder = FakeEmbedder::new();
    // The first sync creates the extensions and tables; tests take turns at that.
    let synced = {
        let _turn = PREPARE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sync_with(root, &mut embedder, &mut |_| {})?
    };
    assert_eq!(synced.files_read, 2);
    assert!(
        !index_file(&state_dir(root, None)).exists(),
        "the Postgres collection writes no SQLite index"
    );

    let words = basalt_rag_core::query(root, "lathe", Mode::Words, 5, None)?;
    assert_eq!(words[0].entry.file, "notes/lathe.md");
    let meaning = basalt_rag_core::query(
        root,
        "The lathe needs a new belt.",
        Mode::Meaning,
        5,
        Some(&mut embedder as &mut dyn Embedder),
    )?;
    assert_eq!(meaning[0].entry.file, "notes/lathe.md");

    let qa = "{\"query\":\"lathe belt\",\"expected_sources\":[{\"path\":\"notes/lathe.md\"}]}\n";
    let scored = eval::run_in(root, None, qa, 3, &mut embedder, None)?;
    eval::require_recall(&scored, 1.0)?;

    let mut registry = Registry::load(&root.join("registry.toml"))?;
    registry.register("e2e-notes", &root.canonicalize()?)?;
    let rows = collections::list(&registry);
    let row = rows.first().ok_or("the collection is listed")?;
    assert_eq!(row.files, Some(2));
    assert!(row.problem.is_none(), "{:?}", row.problem);

    let home = TempDir::new()?;
    let status = status_in(root, None, home.path());
    assert!(
        matches!(status.verdict(), Verdict::Ready),
        "a synced Postgres collection is ready"
    );
    assert!(status.store.iter().any(|(label, _)| label == "connection"));
    Ok(())
}

#[test]
fn a_postgres_collection_before_its_first_sync_is_out_of_date_not_broken() -> TestResult {
    let schema = Schema::new("fresh");
    let folder = shared_folder(&schema.0)?;
    let home = TempDir::new()?;
    let status = status_in(folder.path(), None, home.path());
    assert!(
        matches!(status.verdict(), Verdict::OutOfDate),
        "no tables yet: out of date, fixed by sync"
    );
    assert!(!index_file(&state_dir(folder.path(), None)).exists());
    Ok(())
}
