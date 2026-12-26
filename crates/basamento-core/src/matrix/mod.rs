//! `eval --matrix`: builds every valid combination of `[eval.matrix]` in a temporary index,
//! scores each over the same questions and names the winner. The collection's own index does
//! not change; the chunking and embedding of a combination are shared through the cache.

pub mod cli;
pub mod grid;
pub mod record;
pub mod stats;
pub mod table;
pub mod write;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use toml::Value;

use crate::commands_consent;
use crate::config::{self, chunking_text, Config, Embed, Retrieve, CONFIG_FILE};
use crate::consent::{self, Estimate};
use crate::contract::{Mode, Store};
use crate::embed::{self, remote, Embedder};
use crate::error::{Error, Result};
use crate::eval::{self, Question};
use crate::filter::{self, Filter};
use crate::freshness;
use crate::index::sha256_hex;
use crate::init::INDEX_DIR;
use crate::pipeline;
use crate::prompt::{Answer, Prompt};
use crate::query::{query_at, Ask, Models};
use crate::rerank::Reranker;
use crate::sync::{sync_into, Target};
use crate::Progress;
use grid::{Grid, Invalid, Setting};

/// Most combinations a matrix runs without `--max-combinations`.
pub const LIMIT: usize = 64;
/// Fewer questions than this make the comparison weak.
pub const WEAK_BELOW: usize = 30;
/// Measured runs of each question, after one warm-up run.
const TIMED_RUNS: usize = 3;

/// What the matrix will do, worked out before it starts.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Grid of settings to build the combinations from.
    pub grid: Grid,
    /// Distinct chunking settings among the valid combinations: each one is split once.
    pub chunk_sets: usize,
    /// Distinct embedding settings among the valid combinations: each one is embedded once.
    pub embed_sets: usize,
    /// Estimated tokens to embed for one chunking of the collection (a quarter of its bytes).
    pub tokens: usize,
    /// Questions every combination is scored on.
    pub questions: Vec<Question>,
    /// Catalogue files the matrix downloads on first use, as name and size in bytes.
    pub downloads: Vec<(String, u64)>,
    /// Hash of the settings, the questions and the documents: the name of the matrix folder.
    pub hash: String,
}

/// One row of the table: a combination with what it measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Settings this row was built with.
    pub settings: Vec<Setting>,
    /// Human-readable label of the row.
    pub label: String,
    /// Mean recall over the questions.
    pub recall: f64,
    /// Mean reciprocal rank.
    pub mrr: f64,
    /// Normalised discounted cumulative gain.
    pub ndcg: f64,
    /// Confidence interval of the recall.
    pub interval: (f64, f64),
    /// Whether the interval of nDCG@k against the first row contains zero.
    pub tied: bool,
    /// Median time per query, in milliseconds.
    pub p50_ms: Option<f64>,
    /// 95th percentile time per query, in milliseconds.
    pub p95_ms: Option<f64>,
    /// Passages in the index.
    pub passages: usize,
    /// Bytes the index takes on disk.
    pub index_bytes: u64,
}

/// Everything `eval --matrix` prints.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// How many hits each question asked for.
    pub k: usize,
    /// Questions asked.
    pub questions: usize,
    /// Whether the result is too weak to trust.
    pub weak: bool,
    /// Combinations that could not run.
    pub invalid: Vec<Invalid>,
    /// Best first: nDCG@k, then recall@k.
    pub rows: Vec<Row>,
    /// Index into `rows` of the winner.
    pub winner: Option<usize>,
}

/// Loads the embedder of a combination.
pub type Embedding<'a> = dyn FnMut(&Embed) -> Result<Box<dyn Embedder>> + 'a;
/// Loads the second pass of a combination, when its settings ask for one.
pub type Reranking<'a> = dyn FnMut(&Retrieve) -> Result<Option<Box<dyn Reranker>>> + 'a;

/// What the caller provides: the models of a combination, the progress and the consent.
pub struct Deps<'a> {
    /// Embedder to measure with.
    pub embedder: &'a mut Embedding<'a>,
    /// Reranker to measure with.
    pub reranker: &'a mut Reranking<'a>,
    /// Receives progress while the matrix runs.
    pub progress: &'a mut dyn FnMut(Progress),
    /// Whether to answer yes to every prompt.
    pub assume_yes: bool,
    /// Asks the person a question when a remote host needs a confirmation.
    pub approve: &'a mut dyn FnMut(&Prompt) -> Answer,
}

/// Expands the matrix and checks it: the count limit, the questions and an up-to-date
/// collection. Nothing is built yet.
pub fn plan(
    root: &Path,
    env: Option<&str>,
    qa: &str,
    matrix: &BTreeMap<String, Vec<Value>>,
    max_combinations: Option<usize>,
) -> Result<Plan> {
    let count = grid::count(matrix)
        .ok_or_else(|| Error::Eval("the matrix has too many combinations to count".to_owned()))?;
    if count > LIMIT && max_combinations.is_none_or(|max| max < count) {
        return Err(Error::Eval(format!(
            "the matrix has {count} combinations, more than {LIMIT}: pass --max-combinations {count} to run them all"
        )));
    }
    let questions = eval::parse_qa(qa)?;
    if freshness::pending_in(root, env)? != 0 {
        return Err(Error::Eval(
            "the collection has changes that are not in its index: run `sync` before a matrix"
                .to_owned(),
        ));
    }
    let base = config::load_env(root, env)?;
    let grid = grid::expand(&root.join(CONFIG_FILE), &base, matrix)?;
    let store = pipeline::open_collection_store(root, env)?;
    let files = store.files()?;
    let bytes: i64 = files.iter().map(|file| file.size).sum();
    let mut hashing = grid.valid.iter().map(grid::combo_label).collect::<Vec<_>>();
    hashing.push(qa.to_owned());
    hashing.extend(
        files
            .iter()
            .map(|file| format!("{}={}", file.path, file.sha256)),
    );
    let home = embed::default_home().ok();
    let mut downloads = BTreeMap::new();
    for combo in &grid.valid {
        for (name, size) in embed::pending_downloads(home.as_deref(), &combo.config.embed) {
            downloads.insert(name.to_owned(), size);
        }
    }
    let chunk_sets = distinct(grid.valid.iter().map(|c| chunking_text(&c.config.chunk)));
    let embed_sets = distinct(grid.valid.iter().map(|c| format!("{:?}", c.config.embed)));
    // Every chunking is embedded once per embedding setting, so both multiply the estimate.
    let per_pass = usize::try_from(bytes.max(0) / 4).unwrap_or(usize::MAX);
    Ok(Plan {
        chunk_sets,
        embed_sets,
        tokens: per_pass
            .saturating_mul(chunk_sets.max(1))
            .saturating_mul(embed_sets.max(1)),
        questions,
        downloads: downloads.into_iter().collect(),
        hash: sha256_hex(hashing.join("\n").as_bytes()),
        grid,
    })
}

/// The number of distinct items of `items`.
fn distinct(items: impl Iterator<Item = String>) -> usize {
    items.collect::<HashSet<String>>().len()
}

/// Runs the plan: each valid combination not yet recorded is built, scored and timed, then the
/// rows are ordered and the winner is named. The matrix folder is removed at the end.
pub fn run(
    root: &Path,
    env: Option<&str>,
    plan: &Plan,
    k: usize,
    mut deps: Deps<'_>,
) -> Result<Outcome> {
    let parses: Vec<&config::Parse> = plan.grid.valid.iter().map(|c| &c.config.parse).collect();
    commands_consent::confirm_all(root, &parses, deps.assume_yes, deps.approve)?;
    confirm_remote(
        root,
        env,
        plan,
        deps.assume_yes,
        deps.approve,
        deps.progress,
    )?;
    let folder = matrix_folder(root, &plan.hash);
    clear_other_matrices(root, &folder)?;
    fs::create_dir_all(&folder).map_err(|source| io(&folder, source))?;
    let mut records = record::load(&folder);
    for (index, combo) in plan.grid.valid.iter().enumerate() {
        let label = grid::combo_label(combo);
        if records.iter().any(|done| done.settings == label) {
            continue;
        }
        let state = folder.join(format!("combo-{index}"));
        let done = build_and_score(root, &state, combo, plan, k, &mut deps)?;
        record::append(&folder, &done)?;
        records.push(done);
    }
    let outcome = outcome(plan, k, &records);
    fs::remove_dir_all(&folder).map_err(|source| io(&folder, source))?;
    Ok(outcome)
}

/// Builds the temporary index of one combination, scores it and times its queries. The index
/// is removed afterwards; only its size is kept.
fn build_and_score(
    root: &Path,
    state: &Path,
    combo: &grid::Combo,
    plan: &Plan,
    k: usize,
    deps: &mut Deps<'_>,
) -> Result<record::Record> {
    let mut model = (deps.embedder)(&combo.config.embed)?;
    let models_reranker = (deps.reranker)(&combo.config.retrieve)?;
    let runner = pipeline::pdf_runner()?;
    // A combination's index is a temporary SQLite file, whatever `[store]` the collection uses.
    let mut config = combo.config.clone();
    config.store = config::Store {
        kind: "sqlite".to_owned(),
        pgvector: None,
        qdrant: None,
    };
    sync_into(
        Target {
            root,
            env: None,
            state,
        },
        &config,
        model.as_mut(),
        &mut *deps.progress,
        &runner,
        false,
    )?;
    let store = pipeline::open_existing(state)?;
    let report = eval::score(
        root,
        store.as_ref(),
        &config,
        &plan.questions,
        eval::Scope { k, counted: None },
        model.as_mut(),
        models_reranker.as_deref(),
    )?;
    let name = eval::primary_name(&combo.config.retrieve, models_reranker.is_some());
    let Some(row) = report
        .modes
        .iter()
        .find(|mode| mode.name == name)
        .or_else(|| report.modes.last())
        .cloned()
    else {
        return Err(Error::Eval(
            "the scores of a combination have no row".to_owned(),
        ));
    };
    let times = time_queries(
        root,
        store.as_ref(),
        &config,
        &plan.questions,
        k,
        model.as_mut(),
        models_reranker.as_deref(),
    )?;
    let index_bytes = dir_bytes(state);
    fs::remove_dir_all(state).map_err(|source| io(state, source))?;
    Ok(record::Record {
        settings: grid::combo_label(combo),
        recall: row.recall,
        mrr: row.mrr,
        ndcg: row.ndcg,
        per_question: report.ndcg_per_question,
        times,
        passages: report.passages,
        index_bytes,
    })
}

/// Each question once to warm up, then [`TIMED_RUNS`] measured runs, in milliseconds. The
/// searches are the ones the configuration makes: its mode, with the second pass if any.
fn time_queries(
    root: &Path,
    store: &dyn Store,
    config: &Config,
    questions: &[Question],
    k: usize,
    embedder: &mut dyn Embedder,
    reranker: Option<&dyn Reranker>,
) -> Result<Vec<f64>> {
    let mode = config.retrieve.mode.parse::<Mode>().unwrap_or(Mode::Hybrid);
    let mut times = Vec::new();
    for question in questions {
        let filter = question_filter(question)?;
        let ask = Ask {
            text: &question.query,
            mode,
            filter: &filter,
            limit: k,
        };
        let search = |embedder: &mut dyn Embedder| {
            let models = Models {
                embedder: Some(&mut *embedder),
                reranker,
            };
            query_at(root, store, config, ask, models)
        };
        search(embedder)?;
        for _ in 0..TIMED_RUNS {
            let started = Instant::now();
            search(embedder)?;
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    Ok(times)
}

fn question_filter(question: &Question) -> Result<Filter> {
    match &question.filter {
        Some(text) => filter::parse(text),
        None => Ok(Filter::default()),
    }
}

/// Orders the records into rows, marks the ties with the first row and names the winner.
fn outcome(plan: &Plan, k: usize, records: &[record::Record]) -> Outcome {
    let mut rows: Vec<Row> = plan
        .grid
        .valid
        .iter()
        .filter_map(|combo| {
            let label = grid::combo_label(combo);
            let done = records.iter().find(|done| done.settings == label)?;
            Some(row_of(&combo.settings, label, done))
        })
        .collect();
    rows.sort_by(|a, b| {
        b.ndcg
            .total_cmp(&a.ndcg)
            .then(b.recall.total_cmp(&a.recall))
    });
    mark_ties(&mut rows, records);
    let winner = winner_of(&rows);
    Outcome {
        k,
        questions: plan.questions.len(),
        weak: plan.questions.len() < WEAK_BELOW,
        invalid: plan.grid.invalid.clone(),
        rows,
        winner,
    }
}

fn row_of(settings: &[Setting], label: String, done: &record::Record) -> Row {
    let (p50, p95) =
        stats::percentiles(&done.times).map_or((None, None), |(p50, p95)| (Some(p50), Some(p95)));
    Row {
        settings: settings.to_vec(),
        label,
        recall: done.recall,
        mrr: done.mrr,
        ndcg: done.ndcg,
        interval: (0.0, 0.0),
        tied: false,
        p50_ms: p50,
        p95_ms: p95,
        passages: done.passages,
        index_bytes: done.index_bytes,
    }
}

/// Sets the interval and the tie of each row against the first, by a paired bootstrap of the
/// per-question nDCG@k differences.
fn mark_ties(rows: &mut [Row], records: &[record::Record]) {
    let Some(first) = rows
        .first()
        .and_then(|row| per_question(records, &row.label))
    else {
        return;
    };
    for row in rows.iter_mut() {
        let Some(own) = per_question(records, &row.label) else {
            continue;
        };
        let diffs: Vec<f64> = own.iter().zip(&first).map(|(a, b)| a - b).collect();
        row.interval = stats::paired_interval(&diffs, stats::SEED, stats::RESAMPLES);
        row.tied = stats::tied(row.interval);
    }
}

fn per_question(records: &[record::Record], label: &str) -> Option<Vec<f64>> {
    records
        .iter()
        .find(|done| done.settings == label)
        .map(|done| done.per_question.clone())
}

/// Among the rows tied with the first: the lowest median time rounded to 10 ms, then the
/// smallest index, then the first in order.
fn winner_of(rows: &[Row]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.tied)
        .min_by(|(i, a), (j, b)| {
            rounded(a.p50_ms)
                .total_cmp(&rounded(b.p50_ms))
                .then(a.index_bytes.cmp(&b.index_bytes))
                .then(i.cmp(j))
        })
        .map(|(index, _)| index)
}

/// A median in milliseconds rounded to the nearest 10 ms; a missing one sorts last.
fn rounded(p50: Option<f64>) -> f64 {
    p50.map_or(f64::INFINITY, |ms| (ms / 10.0).round())
}

/// Asks before a matrix sends text to a remote host, with the estimated tokens and cost.
fn confirm_remote(
    root: &Path,
    env: Option<&str>,
    plan: &Plan,
    assume_yes: bool,
    approve: &mut dyn FnMut(&Prompt) -> Answer,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let mut seen = HashSet::new();
    for combo in &plan.grid.valid {
        let Some(settings) = remote::settings_for(&combo.config.embed)? else {
            continue;
        };
        if !seen.insert(settings.base_url.clone()) {
            continue;
        }
        consent::for_sync(
            root,
            env,
            &settings,
            Estimate {
                tokens: plan.tokens,
                price: combo.config.embed.price_per_million_tokens,
            },
            assume_yes,
            approve,
            progress,
        )?;
    }
    Ok(())
}

fn matrix_folder(root: &Path, hash: &str) -> PathBuf {
    root.join(INDEX_DIR).join("matrix").join(hash)
}

/// Removes the folders of other matrices: only the one that is running is kept.
fn clear_other_matrices(root: &Path, folder: &Path) -> Result<()> {
    let parent = root.join(INDEX_DIR).join("matrix");
    let Ok(entries) = fs::read_dir(&parent) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path != folder {
            fs::remove_dir_all(&path).map_err(|source| io(&path, source))?;
        }
    }
    Ok(())
}

/// The size of every file under `dir`, in bytes.
fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => dir_bytes(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

fn io(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ndcg: f64, tied: bool, p50: f64, index_bytes: u64) -> Row {
        Row {
            settings: Vec::new(),
            label: String::new(),
            recall: 0.0,
            mrr: 0.0,
            ndcg,
            interval: (0.0, 0.0),
            tied,
            p50_ms: Some(p50),
            p95_ms: Some(p50),
            passages: 0,
            index_bytes,
        }
    }

    #[test]
    fn the_winner_is_the_fastest_tied_row_not_the_first() {
        let rows = [
            row(0.9, true, 104.0, 10),
            row(0.85, false, 10.0, 1),
            row(0.8, true, 101.0, 5),
            row(0.7, true, 101.0, 3),
        ];
        // Row 1 is the fastest but not tied, so it cannot win. Rows 0, 2 and 3 are tied and all
        // round to 10 ms, so the smallest index decides: row 3.
        assert_eq!(winner_of(&rows), Some(3));
    }

    #[test]
    fn a_time_rounded_to_ten_milliseconds_is_one_time() {
        assert_eq!(rounded(Some(104.9)), rounded(Some(100.1)));
        assert_ne!(rounded(Some(104.9)), rounded(Some(115.0)));
        assert_eq!(rounded(None), f64::INFINITY);
    }
}
