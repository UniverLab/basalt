//! The bodies of the three tools, free of the protocol so that they can be tested directly.
//! None of them creates, forgets or reconfigures a collection, and none reads a file that
//! is not indexed.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{json, Value};

use super::answer::{self, Fit};
use crate::progress::ProgressPrinter;
use basalt_rag_core::collections::{self, Row};
use basalt_rag_core::embed::EmbedderSource;
use basalt_rag_core::error::{Error, Result};
use basalt_rag_core::multi;
use basalt_rag_core::pipeline;
use basalt_rag_core::query::Mode;
use basalt_rag_core::registry::{self, Registry};
use basalt_rag_core::rerank::{self, Reranker};
use basalt_rag_core::summary::sync_summary;
use basalt_rag_core::Progress;

/// What the agent asks `search` for.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SearchParams {
    /// The question in plain words. A full sentence or a few specific words work best,
    /// for example "what torque does the rear wheel need".
    pub question: String,
    /// Names of the collections to search, as `collections` lists them. Leave it out to
    /// search every collection.
    pub collections: Option<Vec<String>>,
    /// Most passages to return, from 1 to 10. Leave it out for the `top_k` of basalt.toml
    /// (5 when it does not say), never more than 10.
    pub limit: Option<usize>,
    /// Only passages that meet these conditions, joined by `and`: `path = "notes/**"` or
    /// `path ~ "notes/**"`, `ext = md`, `modified >= 2026-01-01`, or a field of the document
    /// such as `status = "open"` or `tags has "rust"`. Leave it out to search everything.
    #[serde(rename = "where")]
    pub filter: Option<String>,
}

/// What the agent asks `sync` for.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SyncParams {
    /// The name of one collection, as `collections` lists it.
    pub collection: String,
}

/// Every registered collection and what its index holds, as a JSON array.
#[must_use]
pub fn collections(registry: &Registry, now: SystemTime) -> Value {
    Value::Array(
        collections::list(registry)
            .iter()
            .map(|row| row_json(row, now))
            .collect(),
    )
}

fn row_json(row: &Row, now: SystemTime) -> Value {
    json!({
        "name": row.name,
        "folder": row.folder.display().to_string(),
        "missing": row.missing,
        "files": row.files,
        "passages": row.passages,
        "last_sync": row.last_sync.map(|time| collections::ago(time, now)),
        "problem": row.problem,
        "fields": fields_json(&row.folder),
    })
}

/// The fields of a collection's documents, each with up to ten values; empty when its index
/// cannot be read.
fn fields_json(folder: &Path) -> Value {
    let Ok(store) = pipeline::open_collection_store(folder, None) else {
        return json!([]);
    };
    let Ok(summary) = store.fields_summary() else {
        return json!([]);
    };
    Value::Array(
        summary
            .iter()
            .map(|field| {
                json!({"name": field.name, "kind": field.kind, "values": field.values, "more": field.more})
            })
            .collect(),
    )
}

/// The `query --json` document for a hybrid search, with `omitted` and `notice` added.
/// A search in which every selected collection failed gives the error document instead.
pub fn search(
    source: &mut dyn EmbedderSource,
    registry: &Registry,
    cwd: &Path,
    params: &SearchParams,
) -> Result<Value> {
    search_in(source, registry, cwd, params, None)
}

/// Like [`search`], over the indexes of the environment `env`.
pub fn search_in(
    source: &mut dyn EmbedderSource,
    registry: &Registry,
    cwd: &Path,
    params: &SearchParams,
    env: Option<&str>,
) -> Result<Value> {
    let names = params.collections.clone().unwrap_or_default();
    let selection = collections::select(registry, &names, names.is_empty(), cwd)?;
    let settings = multi::settings_of(&selection, env)?;
    let (reranker, skipped) = second_pass(&settings.retrieve.rerank, cwd)?;
    // Without a limit, the file's top_k is used, held to what one answer may hold.
    let limit = params
        .limit
        .unwrap_or_else(|| settings.retrieve.top_k.min(answer::MAX_HITS));
    if !(1..=answer::MAX_HITS).contains(&limit) {
        return Err(Error::BadLimit {
            limit,
            max: answer::MAX_HITS,
        });
    }
    let mode = settings
        .retrieve
        .mode
        .parse::<Mode>()
        .unwrap_or(Mode::Hybrid);
    let filter = match &params.filter {
        Some(text) => basalt_rag_core::filter::parse(text)?,
        None => basalt_rag_core::filter::Filter::default(),
    };
    let mut printer = ProgressPrinter::default();
    let request = multi::Request {
        text: &params.question,
        mode,
        limit,
        no_sync: false,
        env,
        filter: &filter,
        reranker: reranker.as_deref(),
    };
    let mut found = multi::search(
        &selection,
        &request,
        &mut |event: Progress| printer.print(&event),
        source,
    )?;
    if let Some(problem) = found
        .problems
        .first()
        .filter(|_| found.problems.len() == selection.len())
    {
        return Ok(multi::problem_error_json(problem));
    }
    let Fit { hits, omitted } = answer::fit(std::mem::take(&mut found.hits));
    found.hits = hits;
    let mut document = multi::to_json(&params.question, mode, &found);
    if let Value::Object(map) = &mut document {
        map.insert("omitted".to_owned(), json!(omitted));
        let mut notice = answer::notice(omitted);
        for (collection, field) in &found.missing_fields {
            notice.push_str(&format!(
                " No document of {collection} has the field `{field}`, so it matched nothing."
            ));
        }
        if skipped {
            notice.push_str(" The second pass was not applied: its model is not on disk.");
        }
        map.insert("notice".to_owned(), json!(notice));
    }
    Ok(document)
}

/// The second pass of an MCP search. It is loaded only when its model is already on disk, and
/// the server never downloads one. The flag tells the caller it was left out.
fn second_pass(name: &str, cwd: &Path) -> Result<(Option<Arc<dyn Reranker>>, bool)> {
    if name == rerank::NONE {
        return Ok((None, false));
    }
    let home = basalt_rag_core::embed::default_home()?;
    if !rerank::installed(&home) {
        return Ok((None, true));
    }
    let config_path = cwd.join(basalt_rag_core::config::CONFIG_FILE);
    let reranker =
        rerank::shared_for_query(&home, &config_path, name, &rerank::Offline, &mut |_| {})?;
    Ok((Some(reranker), false))
}

/// Brings one registered collection up to date and says what it did in one sentence.
pub fn sync(source: &mut dyn EmbedderSource, registry: &Registry, name: &str) -> Result<Value> {
    sync_in(source, registry, name, None)
}

/// Like [`sync`], for the environment `env`: its source and its index.
pub fn sync_in(
    source: &mut dyn EmbedderSource,
    registry: &Registry,
    name: &str,
    env: Option<&str>,
) -> Result<Value> {
    let folder = registry.resolve(name)?.clone();
    let mut printer = ProgressPrinter::default();
    let progress: &mut dyn FnMut(Progress) = &mut |event| printer.print(&event);
    let embed = basalt_rag_core::config::load_env(&folder, env)?.embed;
    let embedder = source.embedder(&folder, env, &embed, progress)?;
    let report = basalt_rag_core::sync::sync_with_in(&folder, env, embedder, progress)?;
    Ok(json!({
        "collection": name,
        "summary": sync_summary(&report),
        "files_read": report.files_read,
        "changed": report.changed,
        "removed": report.removed,
        "embedded": report.embedded,
        "passages": report.passages,
        "skipped": report.skipped.len(),
    }))
}

/// The registry of collections in the Basalt home folder.
pub fn load_registry() -> Result<Registry> {
    Registry::load(&registry::default_path()?)
}
