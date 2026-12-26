//! Searches several collections and merges them into one ranking. A collection that is
//! missing or cannot be read is reported as a [`Problem`]; the others still answer.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::config::{self, Config, Remote};
use crate::embed::EmbedderSource;
use crate::error::{Error, Result};
use crate::filter::Filter;
use crate::freshness::{refresh_in, Freshness};
use crate::fuse::{rrf, RRF_K};
use crate::pipeline;
use crate::query::{self, hit_json, query_with, verify_model_in, Hit, Mode, Models, JSON_VERSION};
use crate::remote;
use crate::rerank::Reranker;
use crate::Progress;

/// The settings a search takes its defaults from: those of the first selected collection whose
/// folder exists, in environment `env`. Without such a folder, the defaults.
pub fn settings_of(selection: &[(String, PathBuf)], env: Option<&str>) -> Result<Config> {
    match selection
        .iter()
        .map(|(_, folder)| folder)
        .find(|folder| folder.is_dir())
    {
        Some(folder) => config::load_env(folder, env),
        None => Ok(Config::default()),
    }
}

/// A passage found in one collection.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectionHit {
    /// Collection the hit came from.
    pub collection: String,
    /// The hit.
    pub hit: Hit,
    /// The address of the file in its remote service, without credentials. `None` for a
    /// local folder.
    pub uri: Option<String>,
}

/// The remote service a collection reads, when its `basamento.toml` names one.
fn remote_of(folder: &Path, env: Option<&str>) -> Option<Remote> {
    config::load_env(folder, env).ok()?.source.remote
}

/// A collection that could not answer: its name, a stable code and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Collection with the problem.
    pub collection: String,
    /// Stable error code.
    pub code: String,
    /// What went wrong.
    pub message: String,
}

/// The merged answer: the best passages from all collections, what went wrong in the
/// others, and what the freshness check did in each.
#[derive(Debug, Default)]
pub struct Answer {
    /// Hits from every collection.
    pub hits: Vec<CollectionHit>,
    /// Collections that failed.
    pub problems: Vec<Problem>,
    /// Freshness of each collection, by name.
    pub freshness: Vec<(String, Freshness)>,
    /// `(collection, field)`: a field of `--where` that no document of the collection has.
    pub missing_fields: Vec<(String, String)>,
}

impl Answer {
    /// Changed files, over all collections, that are not in their index yet.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.freshness.iter().map(|(_, fresh)| fresh.pending).sum()
    }
}

/// What one search asks for: the words, the mode, the passages per collection, whether the
/// freshness check may sync, and the environment whose indexes are searched.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// The query text.
    pub text: &'a str,
    /// How to match the text.
    pub mode: Mode,
    /// Most hits to return.
    pub limit: usize,
    /// Whether to skip syncing before the query.
    pub no_sync: bool,
    /// Environment to query, if the config names several.
    pub env: Option<&'a str>,
    /// The conditions of `query --where`; empty keeps every passage.
    pub filter: &'a Filter,
    /// The second pass of `[retrieve] rerank`, when one is loaded for this search.
    pub reranker: Option<&'a dyn Reranker>,
}

/// Searches each `(name, folder)` of `selection` and merges the results by reciprocal rank
/// fusion, so the raw scores of different indexes are never compared. Each collection
/// contributes at most `request.limit` passages; the merged answer has at most that many.
///
/// Only a query with no words is an error for the whole search; any other failure is a
/// [`Problem`] of its collection.
pub fn search(
    selection: &[(String, PathBuf)],
    request: &Request,
    progress: &mut dyn FnMut(Progress),
    source: &mut dyn EmbedderSource,
) -> Result<Answer> {
    if query::match_expression(request.text).is_none() {
        return Err(Error::EmptyQuery);
    }
    let limit = request.limit;
    let mut answer = Answer::default();
    let mut groups: Vec<Vec<CollectionHit>> = Vec::new();
    for (name, folder) in selection {
        match search_one(folder, request, progress, source) {
            Ok((hits, fresh, missing)) => {
                answer.freshness.push((name.clone(), fresh));
                answer
                    .missing_fields
                    .extend(missing.into_iter().map(|field| (name.clone(), field)));
                let remote = remote_of(folder, request.env);
                groups.push(
                    hits.into_iter()
                        .map(|hit| CollectionHit {
                            collection: name.clone(),
                            uri: remote
                                .as_ref()
                                .map(|remote| remote::address(remote, &hit.entry.file)),
                            hit,
                        })
                        .collect(),
                );
            }
            Err(problem) => answer.problems.push(to_problem(name, folder, &problem)),
        }
    }
    answer.hits = merge(&groups, limit);
    Ok(answer)
}

/// The models of one search: an embedder, when the search needs one, and the second pass.
fn models<'a>(
    embedder: Option<&'a mut dyn crate::embed::Embedder>,
    reranker: Option<&'a dyn Reranker>,
) -> Models<'a> {
    Models { embedder, reranker }
}

/// One collection: its freshness check, then its passages, best first.
fn search_one(
    root: &Path,
    request: &Request,
    progress: &mut dyn FnMut(Progress),
    source: &mut dyn EmbedderSource,
) -> Result<(Vec<Hit>, Freshness, Vec<String>)> {
    if !root.is_dir() {
        return Err(Error::Io {
            path: root.to_path_buf(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        });
    }
    let env = request.env;
    let fresh = refresh_in(root, env, progress, request.no_sync, source)?;
    let (text, mode, limit) = (request.text, request.mode, request.limit);
    let hits = if mode == Mode::Words {
        query_with(
            root,
            env,
            text,
            mode,
            request.filter,
            limit,
            models(None, request.reranker),
        )?
    } else {
        let embed = config::load_env(root, env)?.embed;
        verify_model_in(&embed, pipeline::open_collection_store(root, env)?.as_ref())?;
        let embedder = source.embedder(root, env, &embed, progress)?;
        query_with(
            root,
            env,
            text,
            mode,
            request.filter,
            limit,
            models(Some(embedder), request.reranker),
        )?
    };
    let missing = query::missing_fields(root, env, request.filter)?;
    Ok((hits, fresh, missing))
}

/// Why a collection could not answer, as a problem with a code and a next step.
fn to_problem(name: &str, folder: &Path, err: &Error) -> Problem {
    let (code, message) = match err {
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => (
            "missing_folder".to_owned(),
            format!(
                "The folder {} is missing. Put it back, or remove the collection with `basamento collections forget {name}`.",
                folder.display()
            ),
        ),
        other => (other.code().to_owned(), other.to_string()),
    };
    Problem {
        collection: name.to_owned(),
        code,
        message,
    }
}

/// Reciprocal rank fusion over the ranked groups: each group is best first, and the
/// result is the best `limit` items overall.
#[must_use]
pub fn merge(groups: &[Vec<CollectionHit>], limit: usize) -> Vec<CollectionHit> {
    let flat: Vec<CollectionHit> = groups.iter().flatten().cloned().collect();
    let mut lists: Vec<Vec<i64>> = Vec::with_capacity(groups.len());
    let mut next = 0usize;
    for group in groups {
        let ids = (next..next + group.len()).map(|i| i64::try_from(i).unwrap_or(i64::MAX));
        lists.push(ids.collect());
        next += group.len();
    }
    rrf(&lists, RRF_K)
        .into_iter()
        .take(limit)
        .filter_map(|fused| {
            usize::try_from(fused.id)
                .ok()
                .and_then(|i| flat.get(i).cloned())
        })
        .collect()
}

/// The `--json` document of a search. Each result names its `collection`; `problems`
/// lists the collections that could not answer.
#[must_use]
pub fn to_json(text: &str, mode: Mode, answer: &Answer) -> Value {
    json!({
        "version": JSON_VERSION,
        "query": text,
        "mode": mode.name(),
        "pending_files": answer.pending(),
        "results": answer.hits.iter().map(collection_hit_json).collect::<Vec<_>>(),
        "problems": answer.problems.iter().map(problem_json).collect::<Vec<_>>(),
        "missing_fields": answer.missing_fields.iter()
            .map(|(collection, field)| json!({"collection": collection, "field": field}))
            .collect::<Vec<_>>(),
    })
}

/// The `--json` document of a search in which the only collection failed: the error.
#[must_use]
pub fn problem_error_json(problem: &Problem) -> Value {
    json!({
        "version": JSON_VERSION,
        "error": { "code": problem.code, "message": problem.message },
    })
}

/// One result of the `--json` document: the passage fields and its `collection`.
#[must_use]
pub fn collection_hit_json(item: &CollectionHit) -> Value {
    let mut value = hit_json(&item.hit);
    if let Value::Object(map) = &mut value {
        map.insert("collection".to_owned(), json!(item.collection));
        if let Some(uri) = &item.uri {
            map.insert("uri".to_owned(), json!(uri));
        }
    }
    value
}

fn problem_json(problem: &Problem) -> Value {
    json!({
        "collection": problem.collection,
        "code": problem.code,
        "message": problem.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::Passage;
    use crate::index::Entry;
    use crate::query::Ranks;

    fn item(collection: &str, file: &str) -> CollectionHit {
        CollectionHit {
            uri: None,
            collection: collection.to_owned(),
            hit: Hit {
                entry: Entry {
                    file: file.to_owned(),
                    passage: Passage {
                        heading_path: String::new(),
                        start_line: 1,
                        end_line: 1,
                        text: file.to_owned(),
                        page_start: None,
                        page_end: None,
                    },
                    context: String::new(),
                },
                found_by: Mode::Words,
                ranks: Ranks {
                    words: Some(1),
                    meaning: None,
                },
                score: 0.0,
                matched: Vec::new(),
                rerank: None,
            },
        }
    }

    fn files(hits: &[CollectionHit]) -> Vec<&str> {
        hits.iter().map(|h| h.hit.entry.file.as_str()).collect()
    }

    #[test]
    fn best_ranks_of_every_collection_come_first_in_one_list() {
        let papers = vec![item("papers", "p1"), item("papers", "p2")];
        let notes = vec![item("notes", "n1"), item("notes", "n2")];
        let merged = merge(&[papers, notes], 10);
        // Rank 1 of each collection ties; the smaller flat index (papers) wins the tie.
        assert_eq!(files(&merged), vec!["p1", "n1", "p2", "n2"]);
        assert_eq!(merged[1].collection, "notes");
    }

    #[test]
    fn the_merged_list_is_cut_to_the_limit() {
        let papers = vec![item("papers", "p1"), item("papers", "p2")];
        let notes = vec![item("notes", "n1")];
        assert_eq!(files(&merge(&[papers, notes], 2)), vec!["p1", "n1"]);
        assert!(merge(&[], 5).is_empty());
    }

    #[test]
    fn the_json_names_each_collection_and_lists_problems() {
        let answer = Answer {
            hits: vec![item("papers", "p1")],
            problems: vec![Problem {
                collection: "notes".to_owned(),
                code: "missing_folder".to_owned(),
                message: "gone".to_owned(),
            }],
            freshness: vec![(
                "papers".to_owned(),
                Freshness {
                    pending: 3,
                    ..Freshness::default()
                },
            )],
            missing_fields: vec![("papers".to_owned(), "status".to_owned())],
        };
        let value = to_json("gearbox", Mode::Words, &answer);
        assert_eq!(value["missing_fields"][0]["field"], "status");
        assert_eq!(value["version"], JSON_VERSION);
        assert_eq!(value["pending_files"], 3);
        assert_eq!(value["results"][0]["collection"], "papers");
        assert_eq!(value["problems"][0]["collection"], "notes");
        assert_eq!(value["problems"][0]["code"], "missing_folder");
    }

    #[test]
    fn a_remote_hit_carries_its_uri_and_a_local_one_does_not() {
        let mut remote = item("cloud", "a.md");
        remote.uri = Some("s3://notes/team/a.md".to_owned());
        assert_eq!(collection_hit_json(&remote)["uri"], "s3://notes/team/a.md");
        let local = item("papers", "b.md");
        assert!(collection_hit_json(&local).get("uri").is_none());
    }

    #[test]
    fn the_address_of_a_remote_file_names_its_place_without_credentials() {
        let remote = Remote::Gdrive {
            folder: "/docs/".into(),
            access_token_env: Some("MY_TOKEN".into()),
        };
        assert_eq!(remote::address(&remote, "x/a.md"), "gdrive://docs/x/a.md");
    }
}
