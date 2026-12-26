//! `query`: word, meaning or hybrid search over the index, with the JSON contract for agents.

use std::path::Path;

use serde_json::{json, Value};

use crate::cache::{self, Cache, Lookup, QUERY};
use crate::config;
use crate::contract::Store;
use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::filter::{Field, Filter};
use crate::index::sha256_hex;
use crate::pipeline;
use crate::rerank::{self, Reranker};
use crate::retrieve::Second;
use crate::vectors;

pub use crate::contract::{Hit, Location, Mode, Ranks};
pub use crate::index::match_expression;

/// Version of the `--json` document. Bump it only when the shape changes.
pub const JSON_VERSION: u64 = 4;

/// Passages for `text`, best first, at most `limit`.
///
/// `embedder` is needed for `Meaning` and `Hybrid`; `Words` never touches it.
/// For those two, a stored model that differs from `basamento.toml` is refused.
pub fn query(
    root: &Path,
    text: &str,
    mode: Mode,
    limit: usize,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Vec<Hit>> {
    query_in(root, None, text, mode, limit, embedder)
}

/// Like [`query`], searching the index of the environment `env`.
pub fn query_in(
    root: &Path,
    env: Option<&str>,
    text: &str,
    mode: Mode,
    limit: usize,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Vec<Hit>> {
    query_in_filtered(root, env, text, mode, &Filter::default(), limit, embedder)
}

/// Like [`query_in`], keeping only the passages that meet `filter` (`query --where`). The filter
/// applies inside the store, before the limit, so a filtered search still returns `limit` hits.
pub fn query_in_filtered(
    root: &Path,
    env: Option<&str>,
    text: &str,
    mode: Mode,
    filter: &Filter,
    limit: usize,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Vec<Hit>> {
    let models = Models {
        embedder,
        reranker: None,
    };
    query_with(root, env, text, mode, filter, limit, models)
}

/// The models a search may use: the embedder for `Meaning` and `Hybrid`, and the second pass
/// when `[retrieve] rerank` asks for one. A model that is absent is simply not used, except
/// that a meaning search without an embedder is an error.
pub struct Models<'a> {
    /// Embedder for meaning queries, if the mode needs one.
    pub embedder: Option<&'a mut dyn Embedder>,
    /// Reranker that reorders the candidates, if the config sets one.
    pub reranker: Option<&'a dyn Reranker>,
}

/// Like [`query_in_filtered`], with the second pass of `models` when the configuration asks.
pub fn query_with(
    root: &Path,
    env: Option<&str>,
    text: &str,
    mode: Mode,
    filter: &Filter,
    limit: usize,
    models: Models<'_>,
) -> Result<Vec<Hit>> {
    let config = config::load_env(root, env)?;
    let store = pipeline::open_collection_store(root, env)?;
    let ask = Ask {
        text,
        mode,
        filter,
        limit,
    };
    query_at(root, store.as_ref(), &config, ask, models)
}

/// What a search asks for: the text, the mode, the condition and how many results.
#[derive(Clone, Copy)]
pub struct Ask<'a> {
    /// The query text.
    pub text: &'a str,
    /// How to match the text.
    pub mode: Mode,
    /// Field conditions a passage must meet.
    pub filter: &'a Filter,
    /// Most hits to return.
    pub limit: usize,
}

/// Like [`query_with`], over the open `store` and with the settings `config` (the matrix of
/// `eval --matrix` searches its temporary indexes this way).
pub fn query_at(
    root: &Path,
    store: &dyn Store,
    config: &config::Config,
    ask: Ask<'_>,
    models: Models<'_>,
) -> Result<Vec<Hit>> {
    let Ask {
        text,
        mode,
        filter,
        limit,
    } = ask;
    if match_expression(text).is_none() {
        return Err(Error::EmptyQuery);
    }
    let Models { embedder, reranker } = models;
    let vector = if mode == Mode::Words {
        None
    } else {
        verify_model_in(&config.embed, store)?;
        let embedder = embedder.ok_or_else(|| {
            Error::Model("this search needs the embedding model, which was not loaded".to_owned())
        })?;
        Some(embed_query_cached(root, &config.embed, text, embedder)?)
    };
    let second = reranker
        .filter(|_| config.retrieve.rerank != rerank::NONE)
        .map(|reranker| Second {
            reranker,
            candidates: config.retrieve.rerank_candidates,
        });
    pipeline::retriever_with(config.retrieve.alpha, second).retrieve(
        store,
        text,
        vector.as_deref(),
        mode,
        filter,
        limit,
    )
}

/// The fields of `filter` that no document of the index of `root` has, each once, in query order.
/// A search on them gives no results, and the caller says so.
pub fn missing_fields(root: &Path, env: Option<&str>, filter: &Filter) -> Result<Vec<String>> {
    let names: Vec<&str> = filter
        .conds
        .iter()
        .filter_map(|cond| match &cond.field {
            Field::Doc(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let store = pipeline::open_collection_store(root, env)?;
    let mut missing: Vec<String> = Vec::new();
    for name in names {
        if !store.field_exists(name)? && !missing.iter().any(|known| known == name) {
            missing.push(name.to_owned());
        }
    }
    Ok(missing)
}

/// The vector of a question: the cached one when this question was asked before with the same
/// provider, model and size; otherwise the model embeds it and the vector is cached. The cache
/// is an optimisation only: a search on a folder that cannot be written still answers, so a
/// cache that cannot be read or written is skipped.
fn embed_query_cached(
    root: &Path,
    embed: &config::Embed,
    text: &str,
    embedder: &mut dyn Embedder,
) -> Result<Vec<f32>> {
    let dimensions = embedder.dimensions();
    let key = cache::query_key(
        &sha256_hex(text.as_bytes()),
        &embed.provider,
        &crate::embed::identity(embed)?,
        dimensions,
    );
    if let Some(vector) = cached_question(root, &key, dimensions) {
        return Ok(vector);
    }
    let vector = embedder.embed_query(text)?;
    if let Ok(mut cache) = Cache::open(root) {
        cache
            .put_all(QUERY, &[(key, vectors::encode(&vector))])
            .ok();
    }
    Ok(vector)
}

/// The cached vector under `key`, when the cache can be read and holds an intact one.
fn cached_question(root: &Path, key: &str, dimensions: usize) -> Option<Vec<f32>> {
    let cache = Cache::open_read_only(root).ok()?;
    match cache.get(QUERY, key).ok()? {
        Lookup::Hit(bytes) => vectors::decode(&bytes, dimensions),
        Lookup::Damaged | Lookup::Miss => None,
    }
}

/// Fails with `ModelMismatch` when the index was not built with the model `basamento.toml` names.
pub fn verify_model(root: &Path) -> Result<()> {
    verify_model_in(
        &config::load(root)?.embed,
        pipeline::open_collection_store(root, None)?.as_ref(),
    )
}

/// Like [`verify_model`], for the index in `state`, with the `[embed]` section `embed`.
pub fn verify_model_in(embed: &config::Embed, store: &dyn Store) -> Result<()> {
    let configured = crate::embed::identity(embed)?;
    let stored = pipeline::stored_model(store)?;
    if stored.as_deref() == Some(configured.as_str()) {
        Ok(())
    } else {
        Err(Error::ModelMismatch { stored, configured })
    }
}

/// Renders an error as the JSON object the `--json` output uses.
pub fn error_json(err: &Error) -> Value {
    json!({
        "version": JSON_VERSION,
        "error": { "code": err.code(), "message": err.to_string() },
    })
}

/// One result of the `--json` document, without the collection that holds it.
#[must_use]
pub fn hit_json(hit: &Hit) -> Value {
    let passage = &hit.entry.passage;
    // A PDF passage has pages instead of lines, so its line numbers are null.
    let lines = passage.page_start.is_none();
    let mut value = json!({
        "file": hit.entry.file,
        "heading_path": passage.heading_path,
        "start_line": lines.then_some(passage.start_line),
        "end_line": lines.then_some(passage.end_line),
        "page_start": passage.page_start,
        "page_end": passage.page_end,
        "text": passage.text,
        "found_by": hit.found_by.name(),
        "ranks": { "words": hit.ranks.words, "meaning": hit.ranks.meaning },
        "score": hit.score,
    });
    if let Some(object) = value.as_object_mut().filter(|_| !hit.matched.is_empty()) {
        let matched: Vec<Value> = hit.matched.iter().map(location_json).collect();
        object.insert("matched".to_owned(), Value::Array(matched));
    }
    if let (Some(object), Some(rerank)) = (value.as_object_mut(), hit.rerank) {
        object.insert("rerank_score".to_owned(), json!(rerank.score));
        object.insert("previous_rank".to_owned(), json!(rerank.previous));
    }
    value
}

/// The JSON of where a matched passage sits, shaped like the location fields of a hit.
fn location_json(location: &Location) -> Value {
    let lines = location.page_start.is_none();
    json!({
        "start_line": lines.then_some(location.start_line),
        "end_line": lines.then_some(location.end_line),
        "page_start": location.page_start,
        "page_end": location.page_end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retrieve::found_by;

    #[test]
    fn words_are_quoted_and_quotes_doubled() {
        assert_eq!(
            match_expression("  calibracion  say\"hi "),
            Some("\"calibracion\" \"say\"\"hi\"".to_owned())
        );
        assert_eq!(match_expression(" \t "), None);
    }

    #[test]
    fn hybrid_hits_say_which_search_found_them() {
        let both = Ranks {
            words: Some(1),
            meaning: Some(3),
        };
        let only_meaning = Ranks {
            words: None,
            meaning: Some(2),
        };
        assert_eq!(found_by(Mode::Hybrid, both), Mode::Hybrid);
        assert_eq!(found_by(Mode::Hybrid, only_meaning), Mode::Meaning);
        assert_eq!(found_by(Mode::Words, both), Mode::Words);
    }

    #[test]
    fn the_error_json_carries_the_version_and_the_code() {
        // The search document is built by `multi::to_json`, which sets `pending_files`
        // (pinned there). This test owns the version and the error shape.
        assert_eq!(JSON_VERSION, 4);
        let value = error_json(&Error::EmptyQuery);
        assert_eq!(value["version"], JSON_VERSION);
        assert_eq!(value["error"]["code"], "empty_query");
    }

    #[test]
    fn modes_parse_by_name() {
        assert_eq!("meaning".parse::<Mode>(), Ok(Mode::Meaning));
        assert!("both".parse::<Mode>().is_err());
    }
}
