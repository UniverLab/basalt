//! The `Store` contract against an imitation of Qdrant's HTTP API, in memory: no network. It
//! answers the requests the store sends (collections, points, scroll, count, delete, query) with
//! the same shapes and the same filter semantics for the conditions the store uses.

#![cfg(feature = "store-qdrant")]

#[cfg(test)]
#[path = "contract/store.rs"]
mod suite;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use basamento_core::contract::{Commit, Store, WordRule};
use basamento_core::embed::DIMENSIONS;
use basamento_core::error::Error;
use basamento_core::filter::parse;
use basamento_core::qdrant::{QdrantStore, Transport, Verb};
use serde_json::{json, Value};

/// One stored point: its payload and its vectors, as the request gave them.
#[derive(Clone)]
struct Stored {
    payload: Value,
    vector: Value,
}

/// One Qdrant collection: its configuration and its points by id.
#[derive(Default)]
struct Collection {
    config: Value,
    points: BTreeMap<u64, Stored>,
}

/// The whole imitation server. `broken` makes every request fail with HTTP 500.
#[derive(Default)]
struct Server {
    collections: BTreeMap<String, Collection>,
    broken: bool,
    keys_sent: Vec<String>,
}

/// The transport handed to the store; the test keeps a handle on the same server.
struct Fake(Arc<Mutex<Server>>);

impl Transport for Fake {
    fn send(
        &self,
        verb: Verb,
        url: &str,
        api_key: Option<&str>,
        body: Option<&Value>,
    ) -> basamento_core::error::Result<(u16, Value)> {
        let mut server = self
            .0
            .lock()
            .map_err(|_| Error::Internal("poisoned".into()))?;
        if let Some(key) = api_key {
            server.keys_sent.push(key.to_owned());
        }
        if server.broken {
            return Ok((500, json!({"status": {"error": "the server is broken"}})));
        }
        let path = url
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .map_or("", |(_, path)| path)
            .split('?')
            .next()
            .unwrap_or_default()
            .to_owned();
        Ok(route(
            &mut server,
            verb,
            &path,
            body.unwrap_or(&Value::Null),
        ))
    }
}

fn route(server: &mut Server, verb: Verb, path: &str, body: &Value) -> (u16, Value) {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match (verb, parts.as_slice()) {
        (Verb::Get, []) => (
            200,
            json!({"title": "fake qdrant", "version": "1.99.0-fake"}),
        ),
        (Verb::Get, ["collections", name]) => match server.collections.get(*name) {
            Some(coll) => (200, json!({"result": {"config": coll.config}})),
            None => (404, json!({"status": {"error": "Not found: collection"}})),
        },
        (Verb::Put, ["collections", name]) => {
            let entry = server.collections.entry((*name).to_owned()).or_default();
            entry.config = json!({"params": body});
            (200, json!({"result": true}))
        }
        (Verb::Put, ["collections", name, "points"]) => upsert(server, name, body),
        (Verb::Post, ["collections", name, "points"]) => retrieve(server, name, body),
        (Verb::Post, ["collections", name, "points", "scroll"]) => scroll(server, name, body),
        (Verb::Post, ["collections", name, "points", "count"]) => count(server, name, body),
        (Verb::Post, ["collections", name, "points", "delete"]) => delete(server, name, body),
        (Verb::Post, ["collections", name, "points", "query"]) => query(server, name, body),
        _ => (404, json!({"status": {"error": "unknown route"}})),
    }
}

fn upsert(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get_mut(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    for point in body["points"].as_array().into_iter().flatten() {
        if let Some(id) = point["id"].as_u64() {
            let stored = Stored {
                payload: point["payload"].clone(),
                vector: point["vector"].clone(),
            };
            coll.points.insert(id, stored);
        }
    }
    (200, json!({"result": {"status": "completed"}}))
}

/// A key of a JSON object, or null when it is missing.
fn field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn render(id: u64, stored: &Stored, body: &Value) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("id".to_owned(), json!(id));
    let with_payload = field(body, "with_payload");
    if with_payload.as_bool().unwrap_or(false) || with_payload.is_object() {
        out.insert(
            "payload".to_owned(),
            restrict(&stored.payload, &with_payload),
        );
    }
    if field(body, "with_vector").as_bool().unwrap_or(false) {
        out.insert("vector".to_owned(), stored.vector.clone());
    }
    Value::Object(out)
}

/// A payload with only the keys a `{"include": [...]}` selection names.
fn restrict(payload: &Value, selection: &Value) -> Value {
    let Some(keys) = selection["include"].as_array() else {
        return payload.clone();
    };
    let mut out = serde_json::Map::new();
    for key in keys.iter().filter_map(Value::as_str) {
        out.insert(key.to_owned(), field(payload, key));
    }
    Value::Object(out)
}

fn retrieve(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    let found: Vec<Value> = body["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| {
            id.as_u64()
                .and_then(|id| coll.points.get(&id).map(|p| render(id, p, body)))
        })
        .collect();
    (200, json!({"result": found}))
}

fn scroll(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    let limit = usize::try_from(body["limit"].as_u64().unwrap_or(10)).unwrap_or(10);
    let from = body["offset"].as_u64().unwrap_or(0);
    let matching: Vec<(&u64, &Stored)> = coll
        .points
        .range(from..)
        .filter(|(_, p)| matches(&p.payload, &body["filter"]))
        .collect();
    let page: Vec<Value> = matching
        .iter()
        .take(limit)
        .map(|(id, p)| render(**id, p, body))
        .collect();
    let next = matching.get(limit).map_or(Value::Null, |(id, _)| json!(id));
    (
        200,
        json!({"result": {"points": page, "next_page_offset": next}}),
    )
}

fn count(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    let n = coll
        .points
        .values()
        .filter(|p| matches(&p.payload, &body["filter"]))
        .count();
    (200, json!({"result": {"count": n}}))
}

fn delete(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get_mut(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    if let Some(ids) = body["points"].as_array() {
        for id in ids.iter().filter_map(Value::as_u64) {
            coll.points.remove(&id);
        }
    } else {
        let doomed: Vec<u64> = coll
            .points
            .iter()
            .filter(|(_, p)| matches(&p.payload, &body["filter"]))
            .map(|(id, _)| *id)
            .collect();
        for id in doomed {
            coll.points.remove(&id);
        }
    }
    (200, json!({"result": {"status": "completed"}}))
}

fn query(server: &mut Server, name: &str, body: &Value) -> (u16, Value) {
    let Some(coll) = server.collections.get(name) else {
        return (404, json!({"status": {"error": "Not found: collection"}}));
    };
    let using = body["using"].as_str().unwrap_or_default();
    let limit = usize::try_from(body["limit"].as_u64().unwrap_or(10)).unwrap_or(10);
    let mut scored: Vec<(f64, u64, &Stored)> = coll
        .points
        .iter()
        .filter(|(_, p)| matches(&p.payload, &body["filter"]))
        .filter_map(|(id, p)| score(&p.vector, using, &body["query"]).map(|s| (s, *id, p)))
        // A words search returns only the passages that share a term; a vector search ranks all.
        .filter(|(s, _, _)| using != "words" || *s > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let points: Vec<Value> = scored
        .iter()
        .take(limit)
        .map(|(s, id, p)| {
            let mut out = render(*id, p, body);
            if let Value::Object(map) = &mut out {
                map.insert("score".to_owned(), json!(s));
            }
            out
        })
        .collect();
    (200, json!({"result": {"points": points}}))
}

/// The score of a point's named vector against the query: a dot product for dense vectors, and a
/// sum over shared term ids for sparse ones.
fn score(vector: &Value, using: &str, query: &Value) -> Option<f64> {
    let stored = vector.get(using)?;
    if let Some(dense) = query.as_array() {
        let stored: Vec<f64> = stored
            .as_array()?
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        let q: Vec<f64> = dense.iter().filter_map(Value::as_f64).collect();
        return Some(stored.iter().zip(&q).map(|(a, b)| a * b).sum());
    }
    let index: Vec<u64> = stored["indices"]
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    let values: Vec<f64> = stored["values"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let qi: Vec<u64> = query["indices"]
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    let qv: Vec<f64> = query["values"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let mut total = 0.0;
    for (term, weight) in qi.iter().zip(&qv) {
        if let Some(pos) = index.iter().position(|t| t == term) {
            total += weight * values.get(pos).copied().unwrap_or(0.0);
        }
    }
    Some(total)
}

/// Whether a payload meets a filter with `must` and `must_not` lists of match conditions.
fn matches(payload: &Value, filter: &Value) -> bool {
    if filter.is_null() {
        return true;
    }
    let holds = |cond: &Value| {
        let value = field(payload, cond["key"].as_str().unwrap_or_default());
        let wanted = field(&cond["match"], "value");
        let any = field(&cond["match"], "any");
        if wanted.is_null() {
            any.as_array().is_some_and(|list| list.contains(&value))
        } else {
            value == wanted
        }
    };
    let must = filter["must"].as_array().into_iter().flatten().all(holds);
    let must_not = filter["must_not"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|c| !holds(c));
    must && must_not
}

/// A fake server and a store over it, prepared for the vector size of the suite.
fn store_on(
    server: &Arc<Mutex<Server>>,
    key: Option<&str>,
) -> basamento_core::error::Result<QdrantStore> {
    let mut store = QdrantStore::new(
        Box::new(Fake(Arc::clone(server))),
        "http://localhost:6333/",
        "basamento_test",
        key.map(str::to_owned),
        "notes",
    );
    store.prepare(DIMENSIONS)?;
    Ok(store)
}

#[test]
fn the_qdrant_store_meets_the_store_contract() {
    let server = Arc::new(Mutex::new(Server::default()));
    let mut store = store_on(&server, None).expect("prepared");
    suite::check_store(&mut store);
    suite::check_filters(&mut store);
}

#[test]
fn a_collection_of_other_vectors_is_refused_and_left_unchanged() {
    let server = Arc::new(Mutex::new(Server::default()));
    {
        let mut guard = server.lock().expect("lock");
        guard.collections.insert(
            "basamento_test".to_owned(),
            Collection {
                config: json!({"vectors": {"dense": {"size": 8, "distance": "Cosine"}},
                               "sparse_vectors": {"words": {"modifier": "idf"}}}),
                points: BTreeMap::new(),
            },
        );
    }
    let mut store = QdrantStore::new(
        Box::new(Fake(Arc::clone(&server))),
        "http://localhost:6333",
        "basamento_test",
        None,
        "notes",
    );
    let err = store.prepare(DIMENSIONS).expect_err("refused");
    assert!(err.to_string().contains("left unchanged"), "{err}");
    let guard = server.lock().expect("lock");
    assert_eq!(
        guard.collections["basamento_test"].config["vectors"]["dense"]["size"],
        8
    );
}

#[test]
fn the_key_is_sent_but_never_shown_in_an_error() {
    let server = Arc::new(Mutex::new(Server::default()));
    let mut store = store_on(&server, Some("sk-test-secret-42")).expect("prepared");
    assert!(server
        .lock()
        .expect("lock")
        .keys_sent
        .iter()
        .all(|k| k == "sk-test-secret-42"));
    server.lock().expect("lock").broken = true;
    let err = store.apply(&Commit::default()).expect_err("broken server");
    assert!(err.to_string().contains("HTTP 500"), "{err}");
    assert!(!err.to_string().contains("sk-test-secret-42"), "{err}");
    let report = store
        .report()
        .expect_err("the broken server cannot be read");
    assert!(
        !report.to_string().contains("sk-test-secret-42"),
        "{report}"
    );
}

#[test]
fn a_leftover_passage_of_an_old_generation_is_never_returned_and_the_next_sync_removes_it() {
    let server = Arc::new(Mutex::new(Server::default()));
    let mut store = store_on(&server, None).expect("prepared");
    suite::fill(&mut store, "a.md", "alpha words here", 0);
    // The interrupted replacement: a passage of a generation the marker does not name.
    {
        let mut guard = server.lock().expect("lock");
        let coll = guard
            .collections
            .get_mut("basamento_test")
            .expect("collection");
        coll.points.insert(
            900,
            Stored {
                payload: json!({"kind": "passage", "collection": "notes", "path": "a.md",
                    "generation": "old", "text": "stale words", "context": "",
                    "heading_path": "", "start_line": 1, "end_line": 1,
                    "page_start": null, "page_end": null, "fields": [], "parent": null}),
                vector: json!({"dense": vec![0.0_f32; DIMENSIONS], "words": {"indices": [1], "values": [1.0]}}),
            },
        );
    }
    let filter = parse("path ~ \"*\"").expect("parses");
    let hits = store
        .search_words("stale", WordRule::EveryWord, &filter, 10)
        .expect("searched");
    assert!(
        hits.is_empty(),
        "a passage of an old generation came back: {hits:?}"
    );
    let before = store.counts().expect("counted").passages;
    store.apply(&Commit::default()).expect("the next sync");
    let after = store.counts().expect("counted").passages;
    assert_eq!(
        after + 1,
        before,
        "the next sync did not remove the leftover"
    );
}
