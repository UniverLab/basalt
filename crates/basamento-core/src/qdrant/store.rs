//! The Qdrant store itself: the struct and its [`Store`] implementation.

use serde_json::{json, Value as Json};

use super::http;
use super::{Transport, Verb};
use crate::contract::{Commit, Counts, FieldSummary, FileRecord, Found, Store, WordRule};
use crate::error::Result;
use crate::filter::Filter;
use crate::frontmatter::Field;
use crate::migrate::Layout;

/// An open Qdrant store for one basamento collection.
pub struct QdrantStore {
    pub(super) transport: Box<dyn Transport>,
    /// Address of the server, without a trailing slash.
    pub(super) base: String,
    /// Name of the Qdrant collection.
    pub(super) collection: String,
    /// The API key, when the server asks for one. Sent, never shown.
    pub(super) key: Option<String>,
    /// The basamento collection key the points carry.
    pub(super) scope: String,
    /// Size of the dense vectors, set by [`QdrantStore::prepare`].
    pub(super) dims: usize,
    /// The address as `status` shows it.
    pub(super) shown: String,
}

impl QdrantStore {
    /// A store over `transport` for the Qdrant collection `collection` at `base`.
    #[must_use]
    pub fn new(
        transport: Box<dyn Transport>,
        base: &str,
        collection: &str,
        key: Option<String>,
        scope: &str,
    ) -> Self {
        let base = base.trim_end_matches('/').to_owned();
        Self {
            transport,
            shown: base.clone(),
            base,
            collection: collection.to_owned(),
            key,
            scope: scope.to_owned(),
            dims: 0,
        }
    }

    /// Creates the Qdrant collection for vectors of `dims` values, or checks the one there: a
    /// collection of another size or distance is refused and left unchanged.
    pub fn prepare(&mut self, dims: usize) -> Result<()> {
        let url = self.collection_url("");
        let (status, body) = self
            .transport
            .send(Verb::Get, &url, self.key.as_deref(), None)?;
        if status == 404 {
            let create = json!({
                "vectors": {"dense": {"size": dims, "distance": "Cosine"}},
                "sparse_vectors": {"words": {"modifier": "idf"}}
            });
            self.call(Verb::Put, &url, Some(&create), "creating the collection")?;
        } else {
            http::expect_ok(status, &body, "reading the collection")?;
            self.check_layout(&body, dims)?;
        }
        self.dims = dims;
        Ok(())
    }

    /// Whether the collection of the points is there.
    pub(super) fn exists(&self) -> Result<bool> {
        let url = self.collection_url("");
        let (status, _) = self
            .transport
            .send(Verb::Get, &url, self.key.as_deref(), None)?;
        Ok(status == 200)
    }

    pub(super) fn check_layout(&self, body: &Json, dims: usize) -> Result<()> {
        let size = body.pointer("/result/config/params/vectors/dense/size");
        let distance = body.pointer("/result/config/params/vectors/dense/distance");
        let words = body.pointer("/result/config/params/sparse_vectors/words");
        let fits = size.and_then(Json::as_u64) == u64::try_from(dims).ok()
            && distance.and_then(Json::as_str) == Some("Cosine")
            && words.is_some();
        if fits {
            return Ok(());
        }
        Err(http::store_error(format!(
            "the Qdrant collection {} has other vectors (it must hold dense vectors of {dims} values under cosine distance, and the words sparse vector); it is left unchanged",
            self.collection
        )))
    }

    /// The address of the Qdrant collection, with `tail` (such as `/points`) after it.
    pub(super) fn collection_url(&self, tail: &str) -> String {
        format!("{}/collections/{}{tail}", self.base, self.collection)
    }

    /// Sends a request and fails unless the status is 2xx.
    pub(super) fn call(
        &self,
        verb: Verb,
        url: &str,
        body: Option<&Json>,
        what: &str,
    ) -> Result<Json> {
        let (status, answer) = self.transport.send(verb, url, self.key.as_deref(), body)?;
        http::expect_ok(status, &answer, what)?;
        Ok(answer)
    }
}

impl Store for QdrantStore {
    fn report(&self) -> Result<Vec<(String, String)>> {
        let (_, root) = self.transport.send(
            Verb::Get,
            &format!("{}/", self.base),
            self.key.as_deref(),
            None,
        )?;
        let version = root
            .get("version")
            .and_then(Json::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let passages = self.count_of(&["passage"])?;
        Ok(vec![
            ("connection".to_owned(), self.shown.clone()),
            ("qdrant collection".to_owned(), self.collection.clone()),
            ("server version".to_owned(), version),
            ("passages".to_owned(), passages.to_string()),
        ])
    }

    fn apply(&mut self, commit: &Commit) -> Result<()> {
        self.apply_commit(commit)
    }

    fn files(&self) -> Result<Vec<FileRecord>> {
        self.file_records()
    }

    fn search_words(
        &self,
        text: &str,
        rule: WordRule,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>> {
        self.search_words_ids(text, rule, filter, limit)
    }

    fn search_vector(&self, vector: &[f32], filter: &Filter, limit: usize) -> Result<Vec<i64>> {
        self.search_vector_ids(vector, filter, limit)
    }

    fn passages(&self, ids: &[i64]) -> Result<Vec<Found>> {
        self.found_by_kind(ids, "passage")
    }

    fn parents(&self, ids: &[i64]) -> Result<Vec<Found>> {
        self.found_by_kind(ids, "parent")
    }

    fn parent_ids(&self, ids: &[i64]) -> Result<Vec<Option<i64>>> {
        self.parent_ids_of(ids)
    }

    fn cached_hashes(&self, model: &str) -> Result<std::collections::HashSet<String>> {
        self.cached_hash_set(model)
    }

    fn store_vectors(&mut self, model: &str, items: &[(&str, &[f32])]) -> Result<()> {
        self.store_vector_points(model, items)
    }

    fn meta_get(&self, key: &str) -> Result<Option<String>> {
        self.meta_value(key)
    }

    fn meta_set(&mut self, key: &str, value: &str) -> Result<()> {
        self.set_meta_point(key, value)
    }

    fn counts(&self) -> Result<Counts> {
        Ok(Counts {
            files: self.count_of(&["file"])?,
            passages: self.count_of(&["passage"])?,
        })
    }

    fn layout(&self) -> Result<Layout> {
        Ok(Layout::Current)
    }

    fn prepared(&self) -> Result<bool> {
        self.exists()
    }

    fn empty_files(&self) -> Result<Vec<String>> {
        self.empty_file_paths()
    }

    fn fields_summary(&self) -> Result<Vec<FieldSummary>> {
        self.fields_of_files()
    }

    fn field_exists(&self, name: &str) -> Result<bool> {
        Ok(self
            .marker_payloads()?
            .iter()
            .any(|marker| has_field(marker, name)))
    }

    fn unreadable_count(&self) -> Result<usize> {
        self.count_unreadable()
    }
}

/// Whether a marker's file has a field with this name.
pub(super) fn has_field(marker: &Json, name: &str) -> bool {
    marker
        .get("fields")
        .and_then(Json::as_array)
        .is_some_and(|fields| {
            fields
                .iter()
                .any(|stored| stored.get("name").and_then(Json::as_str) == Some(name))
        })
}

/// The fields of a commit, by path, as the points carry them.
pub(super) fn fields_by_path(fields: &[(String, Vec<Field>)]) -> Vec<(&str, &[Field])> {
    fields
        .iter()
        .map(|(path, values)| (path.as_str(), values.as_slice()))
        .collect()
}
