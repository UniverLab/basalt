//! `eval --compare`: the same questions over two environments, and what differs between them.
//!
//! Before a collection moves to production, this shows how much its answers change. It refuses
//! to compare two indexes that were not built alike (other settings, or other documents), unless
//! asked to. It reads both stores and changes nothing.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::time::Instant;

use serde_json::{json, Value};

use crate::config::{self, chunking_text};
use crate::contract::{Store, CHUNKING_KEY, MODEL_KEY};
use crate::error::{Error, Result};
use crate::eval::{self, parse_qa, percentiles, Question};
use crate::filter::{self, Filter};
use crate::pipeline;
use crate::query::{query_at, Ask, Hit, Mode, Models};

/// Version of the `--json` document of `eval --compare`. Bump it only when the shape changes.
pub const COMPARE_JSON_VERSION: u64 = 1;

/// Passes over the questions that only warm the stores up; their times are dropped.
const WARM_UP_PASSES: usize = 1;
/// Passes over the questions whose times are measured.
const MEASURED_PASSES: usize = 3;

/// The measures of one environment, or the difference between two (second minus first).
#[derive(Debug, Clone, PartialEq)]
pub struct Measures {
    /// Share of the expected sources found.
    pub recall: f64,
    /// Mean reciprocal rank.
    pub mrr: f64,
    /// Normalised discounted cumulative gain.
    pub ndcg: f64,
    /// Median time per query, in milliseconds.
    pub p50_ms: Option<f64>,
    /// 95th percentile time per query, in milliseconds.
    pub p95_ms: Option<f64>,
}

/// One side of the comparison: the environment, its store, and its measures.
#[derive(Debug, Clone, PartialEq)]
pub struct Side {
    /// Environment that was measured.
    pub environment: String,
    /// Store that was measured.
    pub store: String,
    /// Scores over the questions.
    pub measures: Measures,
}

/// A question whose first k sources differ between the two sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreement {
    /// The question.
    pub query: String,
    /// Sources side A found.
    pub a: Vec<String>,
    /// Sources side B found.
    pub b: Vec<String>,
}

/// The result of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// How many hits each side returned.
    pub k: usize,
    /// Questions asked.
    pub questions: usize,
    /// Scores of side A.
    pub a: Side,
    /// Scores of side B.
    pub b: Side,
    /// Scores of B minus A.
    pub difference: Measures,
    /// Questions on which the two sides differ.
    pub disagreements: Vec<Disagreement>,
    /// What differs between the two indexes; empty unless the comparison was allowed anyway.
    pub different: Vec<String>,
    /// Largest drop allowed, if one was set.
    pub max_drop: Option<f64>,
}

/// One side while it is open: its label, its settings and its store.
struct Target {
    label: String,
    config: config::Config,
    store: Box<dyn Store>,
}

impl Target {
    /// Opens `name` (`None` is the settings outside any environment, labelled `local`).
    fn open(root: &Path, name: Option<&str>) -> Result<Self> {
        Ok(Self {
            label: name.unwrap_or("local").to_owned(),
            config: config::load_env(root, name)?,
            store: pipeline::open_collection_store(root, name)?,
        })
    }

    fn mode(&self) -> Result<Mode> {
        self.config
            .retrieve
            .mode
            .parse::<Mode>()
            .map_err(Error::Eval)
    }
}

/// What `eval --compare` was asked: the two environments (`None` is `local`), the questions,
/// the cutoff, the largest nDCG drop allowed, and whether differing indexes are compared anyway.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Environment of side A, if given.
    pub a: Option<&'a str>,
    /// Environment of side B, if given.
    pub b: Option<&'a str>,
    /// Question file to read.
    pub qa: &'a str,
    /// How many hits to compare.
    pub k: usize,
    /// Largest drop allowed, if set.
    pub max_drop: Option<f64>,
    /// Whether differing environments are allowed.
    pub allow_different: bool,
}

/// Compares the two environments of `request` over its questions, with the top `k` results.
/// `a_models` and `b_models` hold the embedder of each side, so that each side's questions are
/// embedded by the model its own index was built with. Fails when the indexes differ and
/// `allow_different` is not set. The report is built in full first, so the caller can print it
/// before [`check_drop`] judges it.
pub fn compare(
    root: &Path,
    request: &Request<'_>,
    a_models: &mut Models<'_>,
    b_models: &mut Models<'_>,
) -> Result<Report> {
    let Request {
        a,
        b,
        qa,
        k,
        max_drop,
        allow_different,
    } = *request;
    let questions = parse_qa(qa)?;
    let first = Target::open(root, a)?;
    let second = Target::open(root, b)?;
    let different = differences(&first, &second)?;
    if !different.is_empty() && !allow_different {
        return Err(Error::Eval(format!(
            "the two environments were not built alike, so the difference would not come from the store: {}. Pass --allow-different to compare anyway.",
            different.join("; ")
        )));
    }
    // Both sides score the same questions: an expected source counts when either side holds it,
    // and the side that lacks it gets a miss for it.
    let counted: HashSet<String> = eval::indexed_paths(first.store.as_ref())?
        .union(&eval::indexed_paths(second.store.as_ref())?)
        .cloned()
        .collect();
    let side_a = side(root, &first, &questions, k, &counted, a_models)?;
    let side_b = side(root, &second, &questions, k, &counted, b_models)?;
    let difference = minus(&side_a.measures, &side_b.measures);
    let disagreements =
        disagreements(root, (&first, a_models), (&second, b_models), &questions, k)?;
    Ok(Report {
        k,
        questions: questions.len(),
        a: side_a,
        b: side_b,
        difference,
        disagreements,
        different,
        max_drop,
    })
}

/// Fails with `Eval` when nDCG@k of the second side is lower than the first by more than the
/// `--max-drop` value. Passes when no value was given.
pub fn check_drop(report: &Report) -> Result<()> {
    let Some(max) = report.max_drop else {
        return Ok(());
    };
    let drop = report.a.measures.ndcg - report.b.measures.ndcg;
    if drop > max {
        Err(Error::Eval(format!(
            "nDCG@{} of {} is {:.3}, lower than {} ({:.3}) by {drop:.3}, more than --max-drop {max}.",
            report.k,
            report.b.environment,
            report.b.measures.ndcg,
            report.a.environment,
            report.a.measures.ndcg
        )))
    } else {
        Ok(())
    }
}

/// What differs between the two indexes, as sentences; empty when they can be compared.
fn differences(a: &Target, b: &Target) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let text = |target: &Target| chunking_text(&target.config.chunk);
    if text(a) != text(b) {
        out.push(format!(
            "passage settings differ: {} and {}",
            text(a),
            text(b)
        ));
    }
    let parse = |target: &Target| serde_json::to_string(&target.config.parse).unwrap_or_default();
    if parse(a) != parse(b) {
        out.push("parse settings differ".to_owned());
    }
    out.extend(embed_differences(a, b));
    out.extend(meta_differences(a, b)?);
    out.extend(file_differences(a, b)?);
    Ok(out)
}

/// The embedding settings that differ, if any.
fn embed_differences(a: &Target, b: &Target) -> Vec<String> {
    let (x, y) = (&a.config.embed, &b.config.embed);
    let mut out = Vec::new();
    if x.provider != y.provider {
        out.push(format!(
            "embedding provider differs: {} and {}",
            x.provider, y.provider
        ));
    }
    if x.model != y.model {
        out.push(format!(
            "embedding model differs: {} and {}",
            x.model, y.model
        ));
    }
    if x.dimensions != y.dimensions {
        out.push("embedding dimensions differ".to_owned());
    }
    out
}

/// The settings each index was built with, as the index records them, when they differ.
fn meta_differences(a: &Target, b: &Target) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (key, what) in [
        (MODEL_KEY, "built with another embedding model"),
        (CHUNKING_KEY, "split with other passage settings"),
    ] {
        let (x, y) = (a.store.meta_get(key)?, b.store.meta_get(key)?);
        if x != y {
            out.push(format!("the indexes were {what}"));
        }
    }
    Ok(out)
}

/// The indexed files of a store by path, with their content hashes; skipped files are left out.
fn indexed_files(store: &dyn Store) -> Result<BTreeMap<String, String>> {
    Ok(store
        .files()?
        .into_iter()
        .filter(|row| row.skipped.is_none())
        .map(|row| (row.path, row.sha256))
        .collect())
}

/// The files that the two indexes do not share by content hash, as sentences.
fn file_differences(a: &Target, b: &Target) -> Result<Vec<String>> {
    let (x, y) = (
        indexed_files(a.store.as_ref())?,
        indexed_files(b.store.as_ref())?,
    );
    let paths: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
    let mut out = Vec::new();
    for path in paths {
        match (x.get(path), y.get(path)) {
            (Some(left), Some(right)) if left != right => {
                out.push(format!(
                    "{path} has other content in {} and {}",
                    a.label, b.label
                ));
            }
            (Some(_), None) => out.push(format!("{path} is only in {}", a.label)),
            (None, Some(_)) => out.push(format!("{path} is only in {}", b.label)),
            _ => {}
        }
    }
    Ok(out)
}

/// Quality and query times of one side.
fn side(
    root: &Path,
    target: &Target,
    questions: &[Question],
    k: usize,
    counted: &HashSet<String>,
    models: &mut Models<'_>,
) -> Result<Side> {
    let quality = quality(root, target, questions, k, counted, models)?;
    let times = query_times(root, target, questions, k, models)?;
    let (p50_ms, p95_ms) =
        percentiles(&times).map_or((None, None), |(p50, p95)| (Some(p50), Some(p95)));
    Ok(Side {
        environment: target.label.clone(),
        store: target.config.store.kind.clone(),
        measures: Measures {
            recall: quality.recall,
            mrr: quality.mrr,
            ndcg: quality.ndcg,
            p50_ms,
            p95_ms,
        },
    })
}

/// The mean recall, MRR and nDCG of the configured mode, scored as `eval` scores it, over the
/// questions with an expected source in `counted`.
fn quality(
    root: &Path,
    target: &Target,
    questions: &[Question],
    k: usize,
    counted: &HashSet<String>,
    models: &mut Models<'_>,
) -> Result<eval::ModeScore> {
    let embedder = models.embedder.as_deref_mut().ok_or_else(|| {
        Error::Model("this comparison needs the embedding model, which was not loaded".to_owned())
    })?;
    let report = eval::score(
        root,
        target.store.as_ref(),
        &target.config,
        questions,
        eval::Scope {
            k,
            counted: Some(counted),
        },
        embedder,
        None,
    )?;
    let name = eval::primary_name(&target.config.retrieve, false);
    report
        .modes
        .into_iter()
        .find(|mode| mode.name == name)
        .ok_or_else(|| Error::Eval(format!("no row of the report is named {name}")))
}

/// The time of every query in the measured passes, in milliseconds.
fn query_times(
    root: &Path,
    target: &Target,
    questions: &[Question],
    k: usize,
    models: &mut Models<'_>,
) -> Result<Vec<f64>> {
    let mut times = Vec::new();
    for pass in 0..WARM_UP_PASSES + MEASURED_PASSES {
        for question in questions {
            let started = Instant::now();
            search(root, target, &question.query, &Filter::default(), k, models)?;
            if pass >= WARM_UP_PASSES {
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    Ok(times)
}

/// The results of one search of `target` in its configured mode.
fn search(
    root: &Path,
    target: &Target,
    text: &str,
    filter: &Filter,
    k: usize,
    models: &mut Models<'_>,
) -> Result<Vec<Hit>> {
    let ask = Ask {
        text,
        mode: target.mode()?,
        filter,
        limit: k,
    };
    let models = Models {
        embedder: match &mut models.embedder {
            Some(embedder) => Some(&mut **embedder),
            None => None,
        },
        reranker: None,
    };
    query_at(root, target.store.as_ref(), &target.config, ask, models)
}

/// The questions whose first k sources differ between the two sides, with both lists.
fn disagreements(
    root: &Path,
    (a, a_models): (&Target, &mut Models<'_>),
    (b, b_models): (&Target, &mut Models<'_>),
    questions: &[Question],
    k: usize,
) -> Result<Vec<Disagreement>> {
    let mut out = Vec::new();
    for question in questions {
        let filter = match &question.filter {
            Some(text) => filter::parse(text)?,
            None => Filter::default(),
        };
        let left = sources(&search(root, a, &question.query, &filter, k, a_models)?);
        let right = sources(&search(root, b, &question.query, &filter, k, b_models)?);
        if left != right {
            out.push(Disagreement {
                query: question.query.clone(),
                a: left,
                b: right,
            });
        }
    }
    Ok(out)
}

/// The distinct files of `hits`, in the order they came.
fn sources(hits: &[Hit]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for hit in hits {
        if !files.contains(&hit.entry.file) {
            files.push(hit.entry.file.clone());
        }
    }
    files
}

/// The difference `b - a` of two sets of measures; a time is missing when either side has none.
fn minus(a: &Measures, b: &Measures) -> Measures {
    let delta = |x: Option<f64>, y: Option<f64>| x.zip(y).map(|(x, y)| y - x);
    Measures {
        recall: b.recall - a.recall,
        mrr: b.mrr - a.mrr,
        ndcg: b.ndcg - a.ndcg,
        p50_ms: delta(a.p50_ms, b.p50_ms),
        p95_ms: delta(a.p95_ms, b.p95_ms),
    }
}

/// The text report: the sides, the difference, and the questions whose sources differ.
#[must_use]
pub fn render(report: &Report) -> String {
    let mut out = String::new();
    if !report.different.is_empty() {
        out.push_str("The two indexes differ; the comparison was allowed anyway:\n");
        for line in &report.different {
            out.push_str(&format!("  - {line}\n"));
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "{} questions, k = {}\n\n{:<12}{:>12}{:>12}{:>12}\n",
        report.questions, report.k, "", report.a.environment, report.b.environment, "difference"
    ));
    let a = &report.a.measures;
    let b = &report.b.measures;
    let d = &report.difference;
    let rows = [
        (format!("recall@{}", report.k), a.recall, b.recall, d.recall),
        ("mrr".to_owned(), a.mrr, b.mrr, d.mrr),
        (format!("nDCG@{}", report.k), a.ndcg, b.ndcg, d.ndcg),
    ];
    for (label, x, y, delta) in rows {
        out.push_str(&format!("{label:<12}{x:>12.3}{y:>12.3}{delta:>+12.3}\n"));
    }
    for (label, x, y, delta) in [
        ("query p50 ms", a.p50_ms, b.p50_ms, d.p50_ms),
        ("query p95 ms", a.p95_ms, b.p95_ms, d.p95_ms),
    ] {
        out.push_str(&format!(
            "{label:<12}{:>12}{:>12}{:>12}\n",
            fmt_ms(x),
            fmt_ms(y),
            delta.map_or("-".to_owned(), |v| format!("{v:+.1}"))
        ));
    }
    out.push('\n');
    out.push_str(&render_disagreements(report));
    out
}

fn fmt_ms(value: Option<f64>) -> String {
    value.map_or("-".to_owned(), |v| format!("{v:.1}"))
}

fn render_disagreements(report: &Report) -> String {
    if report.disagreements.is_empty() {
        return format!("No question's first {} sources differ.\n", report.k);
    }
    let mut out = format!(
        "{} questions whose first {} sources differ:\n",
        report.disagreements.len(),
        report.k
    );
    for item in &report.disagreements {
        out.push_str(&format!(
            "  {}\n    {}: {}\n    {}: {}\n",
            item.query,
            report.a.environment,
            item.a.join(", "),
            report.b.environment,
            item.b.join(", ")
        ));
    }
    out
}

/// The `--json` document of a comparison (`json_version` 1).
#[must_use]
pub fn to_json(report: &Report) -> Value {
    json!({
        "json_version": COMPARE_JSON_VERSION,
        "k": report.k,
        "questions": report.questions,
        "a": side_json(&report.a),
        "b": side_json(&report.b),
        "difference": measures_json(&report.difference),
        "disagreements": report.disagreements.iter().map(|item| json!({
            "query": item.query,
            "a": item.a,
            "b": item.b,
        })).collect::<Vec<Value>>(),
        "different": report.different,
    })
}

fn side_json(side: &Side) -> Value {
    let measures = &side.measures;
    json!({
        "environment": side.environment,
        "store": side.store,
        "recall": measures.recall,
        "mrr": measures.mrr,
        "ndcg": measures.ndcg,
        "p50_ms": measures.p50_ms,
        "p95_ms": measures.p95_ms,
    })
}

fn measures_json(measures: &Measures) -> Value {
    json!({
        "recall": measures.recall,
        "mrr": measures.mrr,
        "ndcg": measures.ndcg,
        "p50_ms": measures.p50_ms,
        "p95_ms": measures.p95_ms,
    })
}
