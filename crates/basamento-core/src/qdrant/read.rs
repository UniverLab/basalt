//! Reads of the Qdrant store: scrolls, retrievals, counts and the two searches. A search asks
//! for more results until it has enough or the server has no more, and keeps only passages of
//! the current generation of their file, which a marker names.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value as Json};

use super::http::Verb;
use super::ids::{has_all_terms, id_of, sparse_of, tokens};
use super::matcher;
use super::payload::{found_of, record_of};
use super::QdrantStore;
use crate::contract::{FieldSummary, FileRecord, Found, WordRule};
use crate::error::Result;
use crate::filter::Filter;

/// Points per request when several are fetched or changed.
pub const BATCH: usize = 256;

/// The most a scroll asks for in one page.
const PAGE: usize = 256;

/// A point as the server returns it: its id and whichever of payload and vector were asked.
#[derive(Debug, Clone)]
pub struct Point {
    /// Id of the point.
    pub id: i64,
    /// Payload stored with the point.
    pub payload: Json,
    /// Vector stored with the point.
    pub vector: Json,
}

/// Reads a point from the server's answer; `None` when it has no integer id.
fn point_of(json: &Json) -> Option<Point> {
    Some(Point {
        id: json.get("id").and_then(Json::as_i64)?,
        payload: json.get("payload").cloned().unwrap_or(Json::Null),
        vector: json.get("vector").cloned().unwrap_or(Json::Null),
    })
}

fn points_of(answer: &Json) -> Vec<Point> {
    answer
        .as_array()
        .map(|items| items.iter().filter_map(point_of).collect())
        .unwrap_or_default()
}

/// The hits of a word search that share a word with the query and, when `must` is set, hold
/// every one of its words. A real server also returns, with score zero, points that meet the
/// filter and share none.
fn matching(hits: &Json, must: &[String]) -> Json {
    let shares_a_word = |hit: &&Json| {
        let shares = hit
            .get("score")
            .and_then(Json::as_f64)
            .is_none_or(|score| score > 0.0);
        shares && holds_terms(hit.get("payload").unwrap_or(&Json::Null), must)
    };
    hits.as_array()
        .map(|items| items.iter().filter(shares_a_word).cloned().collect())
        .unwrap_or(Json::Null)
}

/// Whether the text a passage is searched by, its context and text, holds every term of
/// `must`. Empty `must` holds for every payload.
fn holds_terms(payload: &Json, must: &[String]) -> bool {
    if must.is_empty() {
        return true;
    }
    let field = |key: &str| payload.get(key).and_then(Json::as_str).unwrap_or_default();
    let embedded = format!("{}\n{}", field("context"), field("text"));
    has_all_terms(&embedded, must)
}

/// A condition that the payload key equals one value.
fn equals(key: &str, value: &str) -> Json {
    json!({"key": key, "match": {"value": value}})
}

/// The filter of one basamento collection's points of the given kinds, with extra conditions.
#[must_use]
pub fn kind_filter(scope: &str, kinds: &[&str], extra: Vec<Json>) -> Json {
    let mut must = vec![
        equals("collection", scope),
        json!({"key": "kind", "match": {"any": kinds}}),
    ];
    must.extend(extra);
    json!({"must": must})
}

/// Whether a point is the current one of its file: its generation is the marker's.
fn is_current(payload: &Json, current: &HashMap<String, String>) -> bool {
    let path = payload.get("path").and_then(Json::as_str);
    let generation = payload.get("generation").and_then(Json::as_str);
    match (path, generation) {
        (Some(path), Some(generation)) => current.get(path).map(String::as_str) == Some(generation),
        _ => false,
    }
}

impl QdrantStore {
    /// All points that match `filter`, page by page.
    pub(super) fn scroll(
        &self,
        filter: &Json,
        with_payload: &Json,
        with_vector: bool,
    ) -> Result<Vec<Point>> {
        let url = self.collection_url("/points/scroll");
        let mut found = Vec::new();
        let mut offset = Json::Null;
        loop {
            let body = json!({
                "filter": filter,
                "limit": PAGE,
                "offset": offset,
                "with_payload": with_payload,
                "with_vector": with_vector,
            });
            let answer = self.call(Verb::Post, &url, Some(&body), "reading the points")?;
            let result = answer.get("result").cloned().unwrap_or(Json::Null);
            found.extend(points_of(result.get("points").unwrap_or(&Json::Null)));
            offset = result
                .get("next_page_offset")
                .cloned()
                .unwrap_or(Json::Null);
            if offset.is_null() {
                return Ok(found);
            }
        }
    }

    /// The points with these ids, in no particular order; missing ids are left out.
    pub(super) fn retrieve(&self, ids: &[i64], payload: bool, vector: bool) -> Result<Vec<Point>> {
        let url = self.collection_url("/points");
        let mut found = Vec::new();
        for batch in ids.chunks(BATCH) {
            let body = json!({"ids": batch, "with_payload": payload, "with_vector": vector});
            let answer = self.call(Verb::Post, &url, Some(&body), "reading the points")?;
            found.extend(points_of(
                &answer.get("result").cloned().unwrap_or(Json::Null),
            ));
        }
        Ok(found)
    }

    /// How many points match: the kinds, of this basamento collection.
    pub(super) fn count_of(&self, kinds: &[&str]) -> Result<usize> {
        self.count_matching(&kind_filter(&self.scope, kinds, Vec::new()))
    }

    fn count_matching(&self, filter: &Json) -> Result<usize> {
        let url = self.collection_url("/points/count");
        let body = json!({"filter": filter, "exact": true});
        let answer = self.call(Verb::Post, &url, Some(&body), "counting the points")?;
        let count = answer
            .pointer("/result/count")
            .and_then(Json::as_u64)
            .unwrap_or(0);
        Ok(usize::try_from(count).unwrap_or(usize::MAX))
    }

    /// The markers of this basamento collection, with their payloads.
    pub(super) fn marker_payloads(&self) -> Result<Vec<Json>> {
        let filter = kind_filter(&self.scope, &["file"], Vec::new());
        let points = self.scroll(&filter, &Json::Bool(true), false)?;
        Ok(points.into_iter().map(|point| point.payload).collect())
    }

    /// The generation that is current for each path, from the markers.
    pub(super) fn current_generations(&self) -> Result<HashMap<String, String>> {
        let filter = kind_filter(&self.scope, &["file"], Vec::new());
        let points = self.scroll(&filter, &json!({"include": ["path", "generation"]}), false)?;
        Ok(points
            .iter()
            .filter_map(|point| {
                let path = point.payload.get("path").and_then(Json::as_str)?;
                let generation = point.payload.get("generation").and_then(Json::as_str)?;
                Some((path.to_owned(), generation.to_owned()))
            })
            .collect())
    }

    /// The file records, sorted by path.
    pub(super) fn file_records(&self) -> Result<Vec<FileRecord>> {
        let mut records: Vec<FileRecord> = self.marker_payloads()?.iter().map(record_of).collect();
        records.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(records)
    }

    /// Passages or parents with these ids, in the order given.
    pub(super) fn found_by_kind(&self, ids: &[i64], kind: &str) -> Result<Vec<Found>> {
        let by_id: HashMap<i64, Json> = self
            .retrieve(ids, true, false)?
            .into_iter()
            .filter(|point| point.payload.get("kind").and_then(Json::as_str) == Some(kind))
            .map(|point| (point.id, point.payload))
            .collect();
        Ok(ids
            .iter()
            .filter_map(|id| by_id.get(id).map(|payload| found_of(*id, payload)))
            .collect())
    }

    /// The parent of each passage with these ids, `None` when it has none.
    pub(super) fn parent_ids_of(&self, ids: &[i64]) -> Result<Vec<Option<i64>>> {
        let by_id: HashMap<i64, Option<i64>> = self
            .retrieve(ids, true, false)?
            .into_iter()
            .map(|point| (point.id, point.payload.get("parent").and_then(Json::as_i64)))
            .collect();
        Ok(ids
            .iter()
            .map(|id| by_id.get(id).copied().flatten())
            .collect())
    }

    /// Hashes of the texts that have a cached vector for `model`.
    pub(super) fn cached_hash_set(&self, model: &str) -> Result<HashSet<String>> {
        let filter = json!({"must": [
            {"key": "kind", "match": {"value": "vector"}},
            {"key": "model", "match": {"value": model}},
        ]});
        let points = self.scroll(&filter, &json!({"include": ["hash"]}), false)?;
        Ok(points
            .iter()
            .filter_map(|point| point.payload.get("hash").and_then(Json::as_str))
            .map(str::to_owned)
            .collect())
    }

    /// The value of a metadata key of this collection, if set.
    pub(super) fn meta_value(&self, key: &str) -> Result<Option<String>> {
        let id = id_of(&["meta", &self.scope, key]);
        let points = self.retrieve(&[id], true, false)?;
        Ok(points.first().and_then(|point| {
            point
                .payload
                .get("value")
                .and_then(Json::as_str)
                .map(str::to_owned)
        }))
    }

    /// Paths of the files read without a skip and with no passages, sorted.
    pub(super) fn empty_file_paths(&self) -> Result<Vec<String>> {
        let filter = kind_filter(&self.scope, &["passage"], Vec::new());
        let with_text = self.scroll(&filter, &json!({"include": ["path"]}), false)?;
        let with: HashSet<String> = with_text
            .iter()
            .filter_map(|point| point.payload.get("path").and_then(Json::as_str))
            .map(str::to_owned)
            .collect();
        let mut paths: Vec<String> = self
            .file_records()?
            .into_iter()
            .filter(|record| record.skipped.is_none() && !with.contains(&record.path))
            .map(|record| record.path)
            .collect();
        paths.sort();
        Ok(paths)
    }

    /// How many file markers say their YAML block could not be read.
    pub(super) fn count_unreadable(&self) -> Result<usize> {
        let extra = vec![json!({"key": "fields_ok", "match": {"value": false}})];
        self.count_matching(&kind_filter(&self.scope, &["file"], extra))
    }

    /// Every field name, kind and value of the files, with the files that have each.
    pub(super) fn fields_of_files(&self) -> Result<Vec<FieldSummary>> {
        let mut by_field: BTreeMap<(String, String), Vec<(String, usize)>> = BTreeMap::new();
        for marker in self.marker_payloads()? {
            let mut seen: HashSet<(String, String, String)> = HashSet::new();
            for stored in marker
                .get("fields")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                let name = stored
                    .get("name")
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                let kind = stored
                    .get("kind")
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                let shown = display_of(stored);
                if seen.insert((name.to_owned(), kind.to_owned(), shown.clone())) {
                    count_value(&mut by_field, name, kind, shown);
                }
            }
        }
        Ok(by_field
            .into_iter()
            .map(|((name, kind), values)| summary(name, kind, values))
            .collect())
    }

    /// Runs one search: the points of `using` nearest to `query`, filtered on the server by
    /// kind, then checked for the current generation, the words in `must` and the conditions of
    /// the filter.
    pub(super) fn search_points(
        &self,
        using: &str,
        query: &Json,
        filter: &Filter,
        limit: usize,
        must: &[String],
    ) -> Result<Vec<i64>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let current = self.current_generations()?;
        let server_filter = kind_filter(&self.scope, &["passage"], Vec::new());
        let url = self.collection_url("/points/query");
        let mut want = limit;
        loop {
            let body = json!({
                "query": query,
                "using": using,
                "filter": server_filter,
                "limit": want,
                "with_payload": true,
            });
            let answer = self.call(Verb::Post, &url, Some(&body), "searching")?;
            let found = answer.pointer("/result/points").unwrap_or(&Json::Null);
            let fetched = found.as_array().map_or(0, Vec::len);
            let points = if using == "words" {
                points_of(&matching(found, must))
            } else {
                points_of(found)
            };
            let kept = keep(&points, &current, filter, limit);
            if kept.len() >= limit || fetched < want {
                return Ok(kept);
            }
            want = want.saturating_mul(2);
        }
    }

    /// Ids of the passages whose words match `text` under `rule`, best first. `EveryWord` keeps
    /// only the passages that hold every word; `AnyWord` keeps those with one, as the sparse
    /// query already ranks them.
    pub(super) fn search_words_ids(
        &self,
        text: &str,
        rule: WordRule,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let (indices, values) = sparse_of(text);
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        let must = match rule {
            WordRule::EveryWord => tokens(text),
            WordRule::AnyWord => Vec::new(),
        };
        let query = json!({"indices": indices, "values": values});
        self.search_points("words", &query, filter, limit, &must)
    }

    /// Ids of the passages nearest to `vector`, nearest first.
    pub(super) fn search_vector_ids(
        &self,
        vector: &[f32],
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>> {
        self.search_points("dense", &json!(vector), filter, limit, &[])
    }
}

/// The ids of the points that are current and meet the filter, at most `limit`, in order.
fn keep(
    points: &[Point],
    current: &HashMap<String, String>,
    filter: &Filter,
    limit: usize,
) -> Vec<i64> {
    points
        .iter()
        .filter(|point| is_current(&point.payload, current))
        .filter(|point| matcher::passes(&point.payload, filter))
        .take(limit)
        .map(|point| point.id)
        .collect()
}

/// A stored value as the summary shows it.
fn display_of(stored: &Json) -> String {
    match stored.get("kind").and_then(Json::as_str) {
        Some("text") => stored
            .get("text")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        Some("bool") => stored
            .get("num")
            .and_then(Json::as_f64)
            .map_or(String::new(), |flag| (flag == 1.0).to_string()),
        Some("time") => stored
            .get("num")
            .and_then(Json::as_i64)
            .map_or(String::new(), crate::filter::time_text),
        _ => stored.get("num").map_or(String::new(), ToString::to_string),
    }
}

fn count_value(
    by_field: &mut BTreeMap<(String, String), Vec<(String, usize)>>,
    name: &str,
    kind: &str,
    shown: String,
) {
    let values = by_field
        .entry((name.to_owned(), kind.to_owned()))
        .or_default();
    match values.iter_mut().find(|(value, _)| *value == shown) {
        Some((_, files)) => *files += 1,
        None => values.push((shown, 1)),
    }
}

/// One field's summary: its ten most frequent values (ties alphabetical) and whether there are more.
fn summary(name: String, kind: String, mut values: Vec<(String, usize)>) -> FieldSummary {
    values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let more = values.len() > 10;
    FieldSummary {
        name,
        kind,
        values: values
            .into_iter()
            .take(10)
            .map(|(value, _)| value)
            .collect(),
        more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_keeps_ten_values_and_says_when_there_are_more() {
        let values: Vec<(String, usize)> = (0..12).map(|n| (format!("v{n:02}"), 1)).collect();
        let summary = summary("tag".into(), "text".into(), values);
        assert_eq!(summary.values.len(), 10);
        assert!(summary.more);
    }

    #[test]
    fn an_answer_without_points_has_none() {
        assert!(points_of(&Json::Null).is_empty());
    }
}
