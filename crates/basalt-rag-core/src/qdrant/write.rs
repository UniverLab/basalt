//! Writes of the Qdrant store. A sync's passages get a new generation and are written before
//! their file's marker is replaced; only then are the old generation's points of that file
//! removed. A search never returns both, and the next sync removes points whose generation is not
//! their file's current one, so an interrupted replacement is finished then.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value as Json};

use super::ids::{id_of, new_generation, sparse_of};
use super::payload::{marker_json, parent_json, passage_json};
use super::read::{kind_filter, Point, BATCH};
use super::store::fields_by_path;
use super::{QdrantStore, Verb};
use crate::contract::{Commit, Entry, FileRecord};
use crate::error::{Error, Result};
use crate::frontmatter::Field;

/// The dense vector of a point that has no meaning of its own: a unit vector on the first axis,
/// which is never zero, so the collection accepts it.
fn unit_vector(dims: usize) -> Vec<f32> {
    let mut vector = vec![0.0_f32; dims];
    if let Some(first) = vector.first_mut() {
        *first = 1.0;
    }
    vector
}

/// The vector of a point with a dense and a words vector.
fn vectors_json(dense: &[f32], words: Option<(Vec<u32>, Vec<f32>)>) -> Json {
    let mut vector = serde_json::Map::new();
    vector.insert("dense".to_owned(), json!(dense));
    if let Some((indices, values)) = words {
        vector.insert(
            "words".to_owned(),
            json!({"indices": indices, "values": values}),
        );
    }
    Json::Object(vector)
}

/// What a sync's passages share: the generation of this write, the file records and the fields.
struct WriteCtx<'a> {
    scope: &'a str,
    generation: &'a str,
    records: HashMap<&'a str, &'a FileRecord>,
    fields: HashMap<&'a str, &'a [Field]>,
}

/// One passage point: the id of this write, the cached vector and the words of its text.
fn passage_point(
    ctx: &WriteCtx<'_>,
    index: usize,
    entry: &Entry,
    hash: &str,
    dense: &[f32],
    parent: Option<i64>,
) -> Json {
    let file_fields = ctx.fields.get(entry.file.as_str()).copied().unwrap_or(&[]);
    let record = ctx.records.get(entry.file.as_str()).copied();
    let words = sparse_of(&entry.embedded_text());
    json!({
        "id": id_of(&[ctx.generation, "passage", &index.to_string()]),
        "vector": vectors_json(dense, Some(words)),
        "payload": passage_json(ctx.scope, ctx.generation, entry, hash, record, file_fields, parent),
    })
}

/// The dense vector of a point as the server returns it, if it has one.
fn dense_of(point: &Point) -> Option<Vec<f32>> {
    serde_json::from_value(point.vector.get("dense")?.clone()).ok()
}

impl QdrantStore {
    /// Applies one sync's writes: orphans first, then the drops, the new points, the markers and
    /// the removal of the replaced generations.
    pub(super) fn apply_commit(&mut self, commit: &Commit) -> Result<()> {
        let generation = new_generation();
        self.remove_orphans()?;
        for file in &commit.drop_files {
            self.delete_where(json!({"must": [
                {"key": "collection", "match": {"value": self.scope}},
                {"key": "path", "match": {"value": file}},
            ]}))?;
        }
        let vectors = self.cached_vectors(
            &commit.model,
            commit.passages.iter().map(|(_, h)| h.as_str()),
        )?;
        let ctx = WriteCtx {
            scope: &self.scope,
            generation: &generation,
            records: commit.files.iter().map(|r| (r.path.as_str(), r)).collect(),
            fields: fields_by_path(&commit.fields).into_iter().collect(),
        };
        let parent_of = self.write_parents(commit, &generation)?;
        let mut points = Vec::with_capacity(commit.passages.len());
        for (index, ((entry, hash), dense)) in commit.passages.iter().zip(&vectors).enumerate() {
            let parent = parent_of.get(index).copied().flatten();
            points.push(passage_point(&ctx, index, entry, hash, dense, parent));
        }
        self.upsert(&points)?;
        let mut markers = Vec::with_capacity(commit.files.len());
        for record in &commit.files {
            let file_fields = ctx.fields.get(record.path.as_str()).copied().unwrap_or(&[]);
            markers.push(self.marker_point(&generation, record, file_fields));
        }
        self.upsert(&markers)?;
        self.remove_replaced(commit, &generation)?;
        self.set_meta_point(crate::contract::MODEL_KEY, &commit.model)?;
        self.set_meta_point(crate::contract::CHUNKING_KEY, &commit.chunking)
    }

    /// Writes the parents of the commit and returns, for each passage, the id of its parent.
    fn write_parents(&self, commit: &Commit, generation: &str) -> Result<Vec<Option<i64>>> {
        let mut parent_of = vec![None; commit.passages.len()];
        let mut points = Vec::with_capacity(commit.parents.len());
        for (number, (entry, members)) in commit.parents.iter().enumerate() {
            let id = id_of(&[generation, "parent", &number.to_string()]);
            points.push(json!({
                "id": id,
                "vector": vectors_json(&unit_vector(self.dims), None),
                "payload": parent_json(&self.scope, generation, entry),
            }));
            for member in members {
                if let Some(slot) = parent_of.get_mut(*member) {
                    *slot = Some(id);
                }
            }
        }
        self.upsert(&points)?;
        Ok(parent_of)
    }

    fn marker_point(&self, generation: &str, record: &FileRecord, fields: &[Field]) -> Json {
        json!({
            "id": id_of(&["file", &self.scope, &record.path]),
            "vector": vectors_json(&unit_vector(self.dims), None),
            "payload": marker_json(&self.scope, generation, record, fields),
        })
    }

    /// The cached dense vectors of the passage texts, in the order of `hashes`.
    fn cached_vectors<'a>(
        &self,
        model: &str,
        hashes: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<Vec<f32>>> {
        let hashes: Vec<&str> = hashes.collect();
        let ids: Vec<i64> = hashes
            .iter()
            .map(|hash| id_of(&["vector", model, hash]))
            .collect();
        let found: HashMap<i64, Vec<f32>> = self
            .retrieve(&ids, false, true)?
            .iter()
            .filter_map(|point| dense_of(point).map(|dense| (point.id, dense)))
            .collect();
        ids.iter()
            .map(|id| {
                found.get(id).cloned().ok_or_else(|| {
                    Error::Internal("no vector is cached for a passage of this sync".to_owned())
                })
            })
            .collect()
    }

    /// Stores vectors for passage texts, keyed by the hash of each text and the model.
    pub(super) fn store_vector_points(&self, model: &str, items: &[(&str, &[f32])]) -> Result<()> {
        let points: Vec<Json> = items
            .iter()
            .map(|(hash, vector)| {
                json!({
                    "id": id_of(&["vector", model, hash]),
                    "vector": vectors_json(vector, None),
                    "payload": {"kind": "vector", "model": model, "hash": hash},
                })
            })
            .collect();
        self.upsert(&points)
    }

    /// Sets a metadata value of this collection.
    pub(super) fn set_meta_point(&self, key: &str, value: &str) -> Result<()> {
        let point = json!({
            "id": id_of(&["meta", &self.scope, key]),
            "vector": vectors_json(&unit_vector(self.dims), None),
            "payload": {"kind": "meta", "collection": self.scope, "key": key, "value": value},
        });
        self.upsert(&[point])
    }

    /// Deletes the points whose generation is not the current one of their file.
    fn remove_orphans(&self) -> Result<()> {
        let current = self.current_generations()?;
        let filter = kind_filter(&self.scope, &["passage", "parent"], Vec::new());
        let points = self.scroll(&filter, &json!({"include": ["path", "generation"]}), false)?;
        let stale: Vec<i64> = points
            .iter()
            .filter(|point| {
                let path = point.payload.get("path").and_then(Json::as_str);
                let generation = point.payload.get("generation").and_then(Json::as_str);
                match (path, generation) {
                    (Some(path), Some(generation)) => {
                        current.get(path).map(String::as_str) != Some(generation)
                    }
                    _ => true,
                }
            })
            .map(|point| point.id)
            .collect();
        self.delete_ids(&stale)
    }

    /// Removes, for each file the commit touched, its points of any other generation.
    fn remove_replaced(&self, commit: &Commit, generation: &str) -> Result<()> {
        let mut paths: HashSet<&str> = commit.files.iter().map(|r| r.path.as_str()).collect();
        paths.extend(commit.passages.iter().map(|(entry, _)| entry.file.as_str()));
        for path in paths {
            let filter = json!({
                "must": [
                    {"key": "collection", "match": {"value": self.scope}},
                    {"key": "path", "match": {"value": path}},
                    {"key": "kind", "match": {"any": ["passage", "parent"]}},
                ],
                "must_not": [{"key": "generation", "match": {"value": generation}}],
            });
            self.delete_where(filter)?;
        }
        Ok(())
    }

    /// Upserts points in batches, waiting until the server has them.
    fn upsert(&self, points: &[Json]) -> Result<()> {
        let url = self.collection_url("/points?wait=true");
        for batch in points.chunks(BATCH) {
            self.call(
                Verb::Put,
                &url,
                Some(&json!({"points": batch})),
                "writing the points",
            )?;
        }
        Ok(())
    }

    fn delete_ids(&self, ids: &[i64]) -> Result<()> {
        let url = self.collection_url("/points/delete?wait=true");
        for batch in ids.chunks(BATCH) {
            self.call(
                Verb::Post,
                &url,
                Some(&json!({"points": batch})),
                "removing points",
            )?;
        }
        Ok(())
    }

    fn delete_where(&self, filter: Json) -> Result<()> {
        let url = self.collection_url("/points/delete?wait=true");
        self.call(
            Verb::Post,
            &url,
            Some(&json!({"filter": filter})),
            "removing points",
        )?;
        Ok(())
    }
}
