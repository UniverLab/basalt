//! The bodies of the three tools, free of the protocol so that they can be tested directly.
//! None of them creates, forgets or reconfigures a collection, and none reads a file that
//! is not indexed.

use std::path::Path;
use std::time::SystemTime;

use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{json, Value};

use super::answer::{self, Fit};
use crate::collections::{self, Row};
use crate::embed::EmbedderSource;
use crate::error::{Error, Result};
use crate::multi;
use crate::progress::ProgressPrinter;
use crate::query::Mode;
use crate::registry::{self, Registry};
use crate::summary::sync_summary;
use crate::Progress;

/// Passages a search returns when `limit` is left out.
pub const DEFAULT_LIMIT: usize = 5;

/// What the agent asks `search` for.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SearchParams {
    /// The question in plain words. A full sentence or a few specific words work best,
    /// for example "what torque does the rear wheel need".
    pub question: String,
    /// Names of the collections to search, as `collections` lists them. Leave it out to
    /// search every collection.
    pub collections: Option<Vec<String>>,
    /// Most passages to return, from 1 to 10. Leave it out for 5.
    pub limit: Option<usize>,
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
    })
}

/// The `query --json` document for a hybrid search, with `omitted` and `notice` added.
/// A search in which every selected collection failed gives the error document instead.
pub fn search(
    source: &mut dyn EmbedderSource,
    registry: &Registry,
    cwd: &Path,
    params: &SearchParams,
) -> Result<Value> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=answer::MAX_HITS).contains(&limit) {
        return Err(Error::BadLimit {
            limit,
            max: answer::MAX_HITS,
        });
    }
    let names = params.collections.clone().unwrap_or_default();
    let selection = collections::select(registry, &names, names.is_empty(), cwd)?;
    let mut printer = ProgressPrinter::default();
    let mut found = multi::search(
        &selection,
        &params.question,
        Mode::Hybrid,
        limit,
        false,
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
    let mut document = multi::to_json(&params.question, Mode::Hybrid, &found);
    if let Value::Object(map) = &mut document {
        map.insert("omitted".to_owned(), json!(omitted));
        map.insert("notice".to_owned(), json!(answer::notice(omitted)));
    }
    Ok(document)
}

/// Brings one registered collection up to date and says what it did in one sentence.
pub fn sync(source: &mut dyn EmbedderSource, registry: &Registry, name: &str) -> Result<Value> {
    let folder = registry.resolve(name)?.clone();
    let mut printer = ProgressPrinter::default();
    let progress: &mut dyn FnMut(Progress) = &mut |event| printer.print(&event);
    let embedder = source.embedder(&folder, progress)?;
    let report = crate::sync::sync_with(&folder, embedder, progress)?;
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
