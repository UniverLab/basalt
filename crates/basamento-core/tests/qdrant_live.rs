//! The `Store` contract against a live Qdrant server. Built only with `--features live-stores`;
//! CI runs it with a service container. The address comes from BASAMENTO_TEST_QDRANT_URL (plain
//! `http` is accepted for this machine). Each test uses a Qdrant collection of its own, deleted
//! when the test ends, pass or fail.
#![cfg(feature = "live-stores")]

#[cfg(test)]
#[path = "contract/store.rs"]
mod suite;

use std::error::Error as StdError;
use std::time::{SystemTime, UNIX_EPOCH};

use basamento_core::embed::fetch::JsonClient;
use basamento_core::embed::DIMENSIONS;
use basamento_core::qdrant::{QdrantStore, Verb};
use std::time::Duration;

type TestResult = Result<(), Box<dyn StdError>>;

const URL_VAR: &str = "BASAMENTO_TEST_QDRANT_URL";

fn url() -> Result<String, Box<dyn StdError>> {
    std::env::var(URL_VAR).map_err(|_| {
        format!("{URL_VAR} must name a Qdrant server, for example http://localhost:6333").into()
    })
}

/// Whether a server is named. Without one the tests say so and pass: CI names the server, while
/// a machine without Qdrant runs the rest of the suite.
fn server_named() -> bool {
    let named = std::env::var(URL_VAR).is_ok();
    if !named {
        eprintln!("skipped: {URL_VAR} is not set, so no live Qdrant is tested here");
    }
    named
}

/// A Qdrant collection of its own for one test. Deleted when the test ends.
struct Collection {
    name: String,
    base: String,
}

impl Collection {
    fn new(tag: &str) -> Result<Self, Box<dyn StdError>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Ok(Self {
            name: format!("live_{tag}_{nanos}"),
            base: url()?,
        })
    }
}

impl Drop for Collection {
    fn drop(&mut self) {
        if let Ok(client) = JsonClient::new(Duration::from_secs(30)) {
            let address = format!(
                "{}/collections/{}",
                self.base.trim_end_matches('/'),
                self.name
            );
            let _ = client.request(Verb::Delete, &address, None, None);
        }
    }
}

/// A store over the live server, prepared for the suite's vector size.
fn store(collection: &Collection, scope: &str) -> Result<QdrantStore, Box<dyn StdError>> {
    let client = JsonClient::new(Duration::from_secs(60))?;
    let mut store = QdrantStore::new(
        Box::new(client),
        &collection.base,
        &collection.name,
        None,
        scope,
    );
    store.prepare(DIMENSIONS)?;
    Ok(store)
}

#[test]
fn the_qdrant_store_meets_the_store_contract_on_a_live_server() -> TestResult {
    if !server_named() {
        return Ok(());
    }
    let collection = Collection::new("contract")?;
    let mut store = store(&collection, "notes")?;
    suite::check_store(&mut store);
    suite::check_filters(&mut store);
    Ok(())
}

#[test]
fn a_live_collection_of_other_vectors_is_refused() -> TestResult {
    if !server_named() {
        return Ok(());
    }
    let collection = Collection::new("size")?;
    let _first = store(&collection, "notes")?;
    let mut other = QdrantStore::new(
        Box::new(JsonClient::new(Duration::from_secs(60))?),
        &collection.base,
        &collection.name,
        None,
        "notes",
    );
    let err = other
        .prepare(DIMENSIONS + 1)
        .expect_err("another size is refused");
    assert!(err.to_string().contains("left unchanged"), "{err}");
    Ok(())
}
