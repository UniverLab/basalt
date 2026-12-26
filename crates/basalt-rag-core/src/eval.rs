//! `eval`: how well a collection answers a set of known questions, as numbers.
//!
//! Each question names the sources that should answer it. Every search mode (words,
//! meaning, hybrid) is run over the index as it is, and the results are scored. `run`
//! never syncs and never writes: the same questions over the same index give the same
//! numbers.

use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::config;
use crate::contract::{Entry, Store};
use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::freshness;
use crate::pipeline;
use crate::query::{query_at, Ask, Hit, Mode, Models};
use crate::rerank::Reranker;
use crate::summary::plural;

/// Where a collection keeps its questions, relative to its root.
pub const QA_FILE: &str = "eval/qa.jsonl";

/// Version of the `--json` document of `eval`. Bump it only when the shape changes.
pub const JSON_VERSION: u64 = 1;

/// The three searches, in the order the report lists them.
const MODES: [Mode; 3] = [Mode::Words, Mode::Meaning, Mode::Hybrid];

/// A place that should answer a question: a file, and optionally a heading or a page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Source {
    /// Path relative to the collection, with `/` separators.
    pub path: String,
    /// Text the passage's heading path must contain.
    #[serde(default)]
    pub heading: Option<String>,
    /// A page the passage must cover (PDF files only).
    #[serde(default)]
    pub page: Option<usize>,
}

/// One line of `eval/qa.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Question {
    /// The question.
    pub query: String,
    /// Sources a good answer must find.
    pub expected_sources: Vec<Source>,
    /// Conditions of `query --where` for this question only.
    #[serde(default, rename = "where")]
    pub filter: Option<String>,
}

/// Mean scores of one search mode over the answered questions.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeScore {
    /// `words`, `meaning` or `hybrid`.
    pub name: String,
    /// Mean recall over the questions.
    pub recall: f64,
    /// Mean reciprocal rank.
    pub mrr: f64,
    /// Normalised discounted cumulative gain.
    pub ndcg: f64,
    /// Median and 95th percentile of the query time in milliseconds; only on the `reranked` row.
    pub p50_ms: Option<f64>,
    /// 95th percentile time per query, in milliseconds.
    pub p95_ms: Option<f64>,
}

/// A question that hybrid search did not answer in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The question that failed.
    pub query: String,
    /// Expected sources that did not appear in the first k results.
    pub missing: Vec<String>,
    /// Distinct files the first k results came from, best first.
    pub got: Vec<String>,
}

/// Everything `eval` prints: the settings it ran with, the counts and the scores.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Embedding model the run used.
    pub model: String,
    /// Longest passage, in characters.
    pub max_passage_chars: usize,
    /// Characters shared by neighbouring passages.
    pub overlap_chars: usize,
    /// Passages in the index.
    pub passages: usize,
    /// Changed files that are not in the index yet.
    pub pending: usize,
    /// The cutoff: how many results count.
    pub k: usize,
    /// Lines in the questions file.
    pub questions: usize,
    /// Questions with at least one expected source in the index.
    pub answered: usize,
    /// Questions whose expected sources are all missing from the index; left out of the means.
    pub unindexed: usize,
    /// Scores for each mode.
    pub modes: Vec<ModeScore>,
    /// Questions that failed.
    pub failures: Vec<Failure>,
    /// nDCG@k of each answered question, in file order, for the row named by
    /// [`primary_name`]. The matrix pairs these between combinations.
    pub ndcg_per_question: Vec<f64>,
}

impl Report {
    /// Mean recall of hybrid search, the figure `--min-recall` checks.
    #[must_use]
    pub fn hybrid_recall(&self) -> f64 {
        self.modes
            .iter()
            .find(|mode| mode.name == Mode::Hybrid.name())
            .map_or(0.0, |mode| mode.recall)
    }
}

/// Parses `eval/qa.jsonl`: one JSON question per non-blank line.
pub fn parse_qa(text: &str) -> Result<Vec<Question>> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| parse_line(index + 1, line))
        .collect()
}

fn parse_line(number: usize, line: &str) -> Result<Question> {
    let question: Question = serde_json::from_str(line)
        .map_err(|err| Error::Eval(format!("qa line {number}: {err}")))?;
    if question.query.trim().is_empty() {
        return Err(Error::Eval(format!("qa line {number}: the query is empty")));
    }
    Ok(question)
}

/// Whether a passage is what a source asks for: the same file, a heading path that contains
/// the heading (when one is named), and a page range that covers the page (when one is named).
#[must_use]
pub fn matches(entry: &Entry, source: &Source) -> bool {
    let passage = &entry.passage;
    entry.file == source.path
        && source
            .heading
            .as_ref()
            .is_none_or(|heading| passage.heading_path.contains(heading.as_str()))
        && source.page.is_none_or(|page| {
            matches!(
                (passage.page_start, passage.page_end),
                (Some(first), Some(last)) if (first..=last).contains(&page)
            )
        })
}

/// Converts a count to `f64`. Counts here are far below `u32::MAX`, so the clamp never applies.
fn as_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

/// recall@k = credited / expected: the share of the expected sources that the first k results
/// hit, each source counted once. `credited` is that number and `expected` the number of
/// expected sources. Defined as 0 when `expected` is 0.
///
/// Example: recall(1, 2) = 1 / 2 = 0.5.
#[must_use]
pub fn recall_at_k(credited: usize, expected: usize) -> f64 {
    if expected == 0 {
        0.0
    } else {
        as_f64(credited) / as_f64(expected)
    }
}

/// Reciprocal rank = 1 / rank of the first relevant result (ranks start at 1). 0 when no
/// result is relevant. MRR is the mean of this over the questions.
///
/// Example: reciprocal_rank(Some(3)) = 1 / 3 = 0.33333.
#[must_use]
pub fn reciprocal_rank(rank: Option<usize>) -> f64 {
    match rank {
        Some(rank) if rank > 0 => 1.0 / as_f64(rank),
        _ => 0.0,
    }
}

/// nDCG@k = DCG / IDCG, with binary gains.
///
/// DCG = sum over the first k results of gain_i / log2(i + 1), with i counted from 1.
/// IDCG = sum over i from 1 to min(k, expected) of 1 / log2(i + 1), the DCG of a perfect
/// ranking. Defined as 0 when IDCG is 0 (no expected source).
///
/// Examples: ndcg(&[1, 0, 1], 2, 3): DCG = 1 + 1/2 = 1.5, IDCG = 1 + 1/log2(3) = 1.63093,
/// so 0.91972. ndcg(&[0, 1], 1, 2): DCG = 1/log2(3) = 0.63093, IDCG = 1, so 0.63093.
#[must_use]
pub fn ndcg_at_k(gains: &[u8], expected: usize, k: usize) -> f64 {
    let dcg: f64 = gains
        .iter()
        .take(k)
        .enumerate()
        .map(|(i, gain)| f64::from(*gain) / discount(i + 1))
        .sum();
    let idcg: f64 = (1..=expected.min(k)).map(|i| 1.0 / discount(i)).sum();
    if idcg == 0.0 {
        0.0
    } else {
        dcg / idcg
    }
}

/// log2(rank + 1): the discount of a result at 1-based `rank`.
fn discount(rank: usize) -> f64 {
    as_f64(rank + 1).log2()
}

/// How one question went in one mode.
#[derive(Debug, Clone, PartialEq)]
struct Judgment {
    recall: f64,
    mrr: f64,
    ndcg: f64,
    /// Expected sources not hit by the first k results, described for a person.
    uncredited: Vec<String>,
    /// Distinct files of the results, best first.
    got: Vec<String>,
}

/// Scores the results of one question against its expected sources. A result gains credit
/// for the first expected source it matches that has no credit yet.
fn judge(hits: &[Hit], expected: &[Source], k: usize) -> Judgment {
    let mut credited: HashSet<usize> = HashSet::new();
    let mut gains: Vec<u8> = Vec::with_capacity(hits.len());
    let mut first_rank = None;
    let mut got: Vec<String> = Vec::new();
    for (position, hit) in hits.iter().enumerate() {
        if !got.contains(&hit.entry.file) {
            got.push(hit.entry.file.clone());
        }
        if first_rank.is_none() && expected.iter().any(|s| matches(&hit.entry, s)) {
            first_rank = Some(position + 1);
        }
        let claim = expected
            .iter()
            .enumerate()
            .find(|(j, source)| !credited.contains(j) && matches(&hit.entry, source));
        match claim {
            Some((j, _)) => {
                credited.insert(j);
                gains.push(1);
            }
            None => gains.push(0),
        }
    }
    let uncredited = expected
        .iter()
        .enumerate()
        .filter(|(j, _)| !credited.contains(j))
        .map(|(_, source)| describe(source))
        .collect();
    Judgment {
        recall: recall_at_k(credited.len(), expected.len()),
        mrr: reciprocal_rank(first_rank),
        ndcg: ndcg_at_k(&gains, expected.len(), k),
        uncredited,
        got,
    }
}

/// A source for a person: its path, then its heading and page when named.
fn describe(source: &Source) -> String {
    let mut text = source.path.clone();
    if let Some(heading) = &source.heading {
        text.push_str(&format!(" (heading {heading})"));
    }
    if let Some(page) = source.page {
        text.push_str(&format!(" (page {page})"));
    }
    text
}

/// Running totals of one row over the answered questions.
#[derive(Debug, Default, Clone)]
struct Sums {
    recall: f64,
    mrr: f64,
    ndcg: f64,
    /// Query times of the row, in milliseconds.
    times: Vec<f64>,
}

/// One row of the report: a search mode, and whether the second pass reads its results.
#[derive(Debug, Clone, Copy)]
struct Row {
    mode: Mode,
    reranked: bool,
}

/// The rows of the report: the three modes, and with a second pass one more, hybrid search
/// with its results read again.
fn rows(reranked: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = MODES
        .iter()
        .map(|&mode| Row {
            mode,
            reranked: false,
        })
        .collect();
    if reranked {
        rows.push(Row {
            mode: Mode::Hybrid,
            reranked: true,
        });
    }
    rows
}

/// The median and the 95th percentile of `times` (nearest rank); None when there are none.
pub(crate) fn percentiles(times: &[f64]) -> Option<(f64, f64)> {
    if times.is_empty() {
        return None;
    }
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some((nearest_rank(&sorted, 50), nearest_rank(&sorted, 95)))
}

/// The value at `percent` of `sorted` by nearest rank. `sorted` must not be empty.
fn nearest_rank(sorted: &[f64], percent: usize) -> f64 {
    let rank = (percent * sorted.len()).div_ceil(100).max(1);
    sorted.iter().copied().nth(rank - 1).unwrap_or(0.0)
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

impl Sums {
    fn add(&mut self, judgment: &Judgment) {
        self.recall += judgment.recall;
        self.mrr += judgment.mrr;
        self.ndcg += judgment.ndcg;
    }

    /// The mean over `answered` questions; 0 when none was answered.
    fn mean(self, row: Row, answered: usize) -> ModeScore {
        let divide = |sum: f64| {
            if answered == 0 {
                0.0
            } else {
                sum / as_f64(answered)
            }
        };
        let (p50_ms, p95_ms) = match percentiles(&self.times) {
            Some((p50, p95)) if row.reranked => (Some(p50), Some(p95)),
            _ => (None, None),
        };
        ModeScore {
            name: if row.reranked {
                "reranked".to_owned()
            } else {
                row.mode.name().to_owned()
            },
            recall: divide(self.recall),
            mrr: divide(self.mrr),
            ndcg: divide(self.ndcg),
            p50_ms,
            p95_ms,
        }
    }
}

/// What a score counts: the cutoff, and which expected sources count.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    /// How many results count.
    pub k: usize,
    /// Paths whose expected sources count. `None` counts the paths the store holds; a comparison
    /// passes the paths both of its sides hold, so that both sides average over the same questions.
    pub counted: Option<&'a HashSet<String>>,
}

/// The paths of the files that the index holds passages for.
pub(crate) fn indexed_paths(store: &dyn Store) -> Result<HashSet<String>> {
    Ok(store
        .files()?
        .into_iter()
        .filter(|row| row.skipped.is_none())
        .map(|row| row.path)
        .collect())
}

/// Runs the questions in `qa` (the text of `eval/qa.jsonl`) against the index of `root`, with
/// the top `k` results of each mode. Changes nothing: it does not sync and does not write.
pub fn run(root: &Path, qa: &str, k: usize, embedder: &mut dyn Embedder) -> Result<Report> {
    run_in(root, None, qa, k, embedder, None)
}

/// Like [`run`], against the index of the environment `env`. With `reranker` set, one more row,
/// `reranked`, reads the hybrid results again with it, and the query times are reported.
pub fn run_in(
    root: &Path,
    env: Option<&str>,
    qa: &str,
    k: usize,
    embedder: &mut dyn Embedder,
    reranker: Option<&dyn Reranker>,
) -> Result<Report> {
    let questions = parse_qa(qa)?;
    let config = config::load_env(root, env)?;
    let store = pipeline::open_collection_store(root, env)?;
    let mut report = score(
        root,
        store.as_ref(),
        &config,
        &questions,
        Scope { k, counted: None },
        embedder,
        reranker,
    )?;
    report.pending = freshness::pending_in(root, env)?;
    Ok(report)
}

/// The name of the row a configuration is judged by: its own mode, or the reranked hybrid row
/// when a second pass reads the results.
#[must_use]
pub fn primary_name(retrieve: &config::Retrieve, reranked: bool) -> String {
    if reranked {
        "reranked".to_owned()
    } else {
        retrieve.mode.clone()
    }
}

fn primary_index(rows: &[Row], name: &str) -> usize {
    rows.iter()
        .position(|row| {
            let row_name = if row.reranked {
                "reranked"
            } else {
                row.mode.name()
            };
            row_name == name
        })
        .unwrap_or(rows.len().saturating_sub(1))
}

/// Scores `questions` against the open `store`, searched with the settings `config`. The
/// report's `pending` is left at 0; the caller that knows the collection fills it in.
pub fn score(
    root: &Path,
    store: &dyn Store,
    config: &config::Config,
    questions: &[Question],
    scope: Scope<'_>,
    embedder: &mut dyn Embedder,
    reranker: Option<&dyn Reranker>,
) -> Result<Report> {
    let k = scope.k;
    let own;
    let indexed: &HashSet<String> = match scope.counted {
        Some(counted) => counted,
        None => {
            own = indexed_paths(store)?;
            &own
        }
    };
    let rows = rows(reranker.is_some());
    let primary = primary_index(&rows, &primary_name(&config.retrieve, reranker.is_some()));
    let mut sums = vec![Sums::default(); rows.len()];
    let mut failures = Vec::new();
    let mut ndcg_per_question = Vec::new();
    let mut answered = 0;
    for question in questions {
        let expected: Vec<Source> = question
            .expected_sources
            .iter()
            .filter(|source| indexed.contains(&source.path))
            .cloned()
            .collect();
        // A condition is read even for a question that is not answered, so a wrong one is refused.
        let filter = match &question.filter {
            Some(text) => crate::filter::parse(text)?,
            None => crate::filter::Filter::default(),
        };
        if expected.is_empty() {
            continue;
        }
        answered += 1;
        for (index, (total, row)) in sums.iter_mut().zip(&rows).enumerate() {
            let models = Models {
                embedder: Some(&mut *embedder),
                reranker: reranker.filter(|_| row.reranked),
            };
            let started = Instant::now();
            let ask = Ask {
                text: &question.query,
                mode: row.mode,
                filter: &filter,
                limit: k,
            };
            let hits = query_at(root, store, config, ask, models)?;
            total.times.push(elapsed_ms(started));
            let judgment = judge(&hits, &expected, k);
            if index == primary {
                ndcg_per_question.push(judgment.ndcg);
            }
            total.add(&judgment);
            if row.mode == Mode::Hybrid && !row.reranked && !judgment.uncredited.is_empty() {
                failures.push(Failure {
                    query: question.query.clone(),
                    missing: judgment.uncredited,
                    got: judgment.got,
                });
            }
        }
    }
    let modes = sums
        .into_iter()
        .zip(rows)
        .map(|(total, row)| total.mean(row, answered))
        .collect();
    Ok(Report {
        model: config.embed.model.clone(),
        max_passage_chars: config.chunk.max_passage_chars,
        overlap_chars: config.chunk.overlap_chars,
        passages: store.counts()?.passages,
        pending: 0,
        k,
        questions: questions.len(),
        answered,
        unindexed: questions.len() - answered,
        modes,
        failures,
        ndcg_per_question,
    })
}

/// Fails with `Eval` when hybrid recall is below `min`, for use in CI.
pub fn require_recall(report: &Report, min: f64) -> Result<()> {
    if report.answered == 0 {
        return Err(Error::Eval(
            "no question has an expected source in the index, so recall cannot be checked."
                .to_owned(),
        ));
    }
    let recall = report.hybrid_recall();
    if recall < min {
        Err(Error::Eval(format!(
            "hybrid recall@{} is {recall:.3}, below --min-recall {min}.",
            report.k
        )))
    } else {
        Ok(())
    }
}

/// The text report. The failures are listed only when `show_failures` is set.
#[must_use]
pub fn render(report: &Report, show_failures: bool) -> String {
    let k = report.k;
    let mut out = format!(
        "model {}; passages up to {} characters with {} overlap; {} in the index\n",
        report.model,
        report.max_passage_chars,
        report.overlap_chars,
        plural(report.passages, "passage"),
    );
    out.push_str(&format!(
        "questions {}, answered {}, not in the index {} (left out of the averages)\n",
        report.questions, report.answered, report.unindexed
    ));
    if report.pending > 0 {
        out.push_str(&format!(
            "{} changed and not in the index yet; the numbers come from the index as it is. Run `basalt-rag sync` to update them.\n",
            plural(report.pending, "file"),
        ));
    }
    for mode in &report.modes {
        out.push_str(&format!(
            "{:<8} recall@{k} {:.3} MRR {:.3} nDCG@{k} {:.3}",
            mode.name, mode.recall, mode.mrr, mode.ndcg
        ));
        if let (Some(p50), Some(p95)) = (mode.p50_ms, mode.p95_ms) {
            out.push_str(&format!(" query p50 {p50:.1} ms p95 {p95:.1} ms"));
        }
        out.push('\n');
    }
    if show_failures {
        out.push_str(&render_failures(&report.failures, k));
    }
    out
}

fn render_failures(failures: &[Failure], k: usize) -> String {
    if failures.is_empty() {
        return format!("No question missed an expected source in the first {k} hybrid results.\n");
    }
    let mut out =
        format!("Questions whose expected source is not in the first {k} hybrid results:\n");
    for failure in failures {
        out.push_str(&format!("- {}\n", failure.query));
        out.push_str(&format!("  missing: {}\n", failure.missing.join(", ")));
        out.push_str(&format!("  got: {}\n", failure.got.join(", ")));
    }
    out
}

/// The `--json` document. It carries the same numbers as [`render`], and always the failures.
#[must_use]
pub fn to_json(report: &Report) -> Value {
    let modes: Vec<Value> = report
        .modes
        .iter()
        .map(|mode| {
            let mut row = json!({ "name": mode.name, "recall": mode.recall, "mrr": mode.mrr, "ndcg": mode.ndcg });
            if let (Some(p50), Some(p95), Some(object)) = (mode.p50_ms, mode.p95_ms, row.as_object_mut()) {
                object.insert("p50_ms".to_owned(), json!(p50));
                object.insert("p95_ms".to_owned(), json!(p95));
            }
            row
        })
        .collect();
    let failures: Vec<Value> = report
        .failures
        .iter()
        .map(|failure| json!({ "query": failure.query, "missing": failure.missing, "got": failure.got }))
        .collect();
    json!({
        "json_version": JSON_VERSION,
        "model": report.model,
        "max_passage_chars": report.max_passage_chars,
        "overlap_chars": report.overlap_chars,
        "passages": report.passages,
        "pending_files": report.pending,
        "k": report.k,
        "questions": report.questions,
        "answered": report.answered,
        "not_in_index": report.unindexed,
        "modes": modes,
        "failures": failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::Passage;

    fn entry(file: &str, heading: &str, pages: Option<(usize, usize)>) -> Entry {
        Entry {
            file: file.to_owned(),
            passage: Passage {
                heading_path: heading.to_owned(),
                start_line: 1,
                end_line: 2,
                page_start: pages.map(|(first, _)| first),
                page_end: pages.map(|(_, last)| last),
                text: String::new(),
            },
            context: String::new(),
        }
    }

    fn source(path: &str, heading: Option<&str>, page: Option<usize>) -> Source {
        Source {
            path: path.to_owned(),
            heading: heading.map(str::to_owned),
            page,
        }
    }

    #[test]
    fn recall_is_the_share_of_expected_sources_hit() {
        assert!((recall_at_k(1, 2) - 0.5).abs() < 1e-12);
        assert!(recall_at_k(0, 0).abs() < 1e-12);
    }

    #[test]
    fn reciprocal_rank_of_the_third_result_is_one_third() {
        assert!((reciprocal_rank(Some(3)) - 0.333_33).abs() < 1e-5);
        assert!(reciprocal_rank(None).abs() < 1e-12);
    }

    #[test]
    fn ndcg_matches_the_hand_computed_cases() {
        assert!((ndcg_at_k(&[1, 0, 1], 2, 3) - 0.919_72).abs() < 1e-5);
        assert!((ndcg_at_k(&[0, 1], 1, 2) - 0.630_93).abs() < 1e-5);
        assert!(ndcg_at_k(&[1], 0, 5).abs() < 1e-12);
    }

    #[test]
    fn a_source_matches_its_file_heading_and_page() {
        let plain = entry("notes/a.md", "Lab > Setup", None);
        assert!(matches(&plain, &source("notes/a.md", None, None)));
        assert!(matches(&plain, &source("notes/a.md", Some("Setup"), None)));
        assert!(!matches(
            &plain,
            &source("notes/a.md", Some("Cleaning"), None)
        ));
        assert!(!matches(&plain, &source("notes/b.md", None, None)));
        assert!(!matches(&plain, &source("notes/a.md", None, Some(2))));

        let pdf = entry("papers/p.pdf", "", Some((3, 4)));
        assert!(matches(&pdf, &source("papers/p.pdf", None, Some(4))));
        assert!(!matches(&pdf, &source("papers/p.pdf", None, Some(5))));
    }

    #[test]
    fn a_bad_line_is_named_by_its_number() {
        let text = "{\"query\": \"a\", \"expected_sources\": []}\n\n{\"query\": 3}\n";
        let Err(Error::Eval(message)) = parse_qa(text) else {
            panic!("a bad line must fail");
        };
        assert!(message.starts_with("qa line 3:"), "{message}");
    }

    #[test]
    fn a_question_with_an_empty_query_is_refused() {
        let Err(Error::Eval(message)) = parse_qa("{\"query\": \" \", \"expected_sources\": []}")
        else {
            panic!("an empty query must fail");
        };
        assert!(message.contains("qa line 1"), "{message}");
    }
}
