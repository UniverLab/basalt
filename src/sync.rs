//! `sync`: bring the index up to date with the folder. Files whose size and time did not
//! change are not read; a file that was read but has the same content only gets its
//! record refreshed; passages already embedded for the model are never embedded again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::chunk::{chunk_markdown, chunk_pages, chunk_text};
use crate::config::{self, Config};
use crate::embed::{self, fetch::HttpFetcher, Embedder};
use crate::error::{Error, Result};
use crate::index::{self, Commit, Entry, FileRecord, Index};
use crate::lock::SyncLock;
use crate::pdf::child::PdfRunner;
use crate::pdf::clean::{clean, Paragraph};
use crate::pdf::PdfText;
use crate::plan::Limits;
use crate::scan::{self, Candidate, Kind};
use crate::Progress;

/// Why a PDF with no text layer is not indexed.
const SCANNED: &str = "scanned: no text layer";

/// Passages per call to the embedder; each batch is stored before the next starts.
const EMBED_BATCH: usize = 16;

/// How long a sync waits for another sync of the same collection to finish.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// What a sync read, stored, embedded and skipped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Files indexed after the sync, skipped ones excluded.
    pub files_read: usize,
    /// Passages in the index after the sync.
    pub passages: usize,
    /// Passages that needed a new vector in this sync.
    pub embedded: usize,
    /// Files that were added or whose content changed.
    pub changed: usize,
    /// Files that left the index because they were deleted or are no longer part of it.
    pub removed: usize,
    /// Relative path and reason, for every file that was not indexed.
    pub skipped: Vec<(String, String)>,
    /// Whether the index was built again from the folder, because an older index could not
    /// be upgraded.
    pub rebuilt: bool,
}

/// Reads every Markdown and plain text file under `root`, embeds what is new and brings
/// the index up to date. The model is loaded before the index is touched, so a missing
/// model leaves the previous index usable.
pub fn sync(root: &Path, progress: &mut dyn FnMut(Progress)) -> Result<SyncReport> {
    let config = config::load(root)?;
    let home = embed::default_home()?;
    let mut embedder = embed::load(
        &home,
        &root.join(config::CONFIG_FILE),
        &config.model,
        &HttpFetcher,
        progress,
    )?;
    sync_with_runner(root, &mut embedder, progress, &this_runner()?)
}

/// Like [`sync`], with the embedder given by the caller. Tests use this with a fake.
pub fn sync_with(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_with_runner(root, embedder, progress, &this_runner()?)
}

/// Like [`sync_with`], with the program that reads PDFs given by the caller. Tests use this
/// to read PDFs with the `basalt-rag` binary and to inject failures.
pub fn sync_with_runner(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    let _lock = SyncLock::acquire(root, LOCK_WAIT)?.ok_or(Error::Busy)?;
    sync_locked_with(root, embedder, progress, runner)
}

/// The work of a sync, for a caller that already holds the [`SyncLock`].
pub fn sync_locked(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_locked_with(root, embedder, progress, &this_runner()?)
}

/// The runner that reads PDFs with the program running this sync.
fn this_runner() -> Result<PdfRunner> {
    PdfRunner::this_binary()
        .map_err(|err| Error::Internal(format!("cannot find the program that reads PDFs: {err}")))
}

fn sync_locked_with(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    let config = config::load(root)?;
    let (candidates, mut skipped) = scan::scan(root, &config);
    let (mut index, rebuilt) = Index::open_for_sync(root)?;
    let model = embedder.model_id().to_owned();
    let chunking = config::chunking_text(&config);
    // A different model means every vector is stale, and other passage settings mean every
    // passage is cut differently; either way every file is read again.
    let rebuild = index.stored_model()?.as_deref() != Some(model.as_str())
        || index.chunking()?.as_deref() != Some(chunking.as_str());
    let stored: HashMap<String, FileRecord> = index
        .file_rows()?
        .into_iter()
        .map(|record| (record.path.clone(), record))
        .collect();
    let plan = decide(&candidates, &stored, rebuild, &mut skipped, runner);
    let passages = chunk_changed(&plan.changed, &config)?;
    let embedded = embed_missing(&mut index, embedder, &passages, &model, progress)?;
    let commit = plan.commit(passages, &model, &chunking);
    index.commit(&commit)?;
    Ok(SyncReport {
        files_read: plan.indexed,
        passages: index.passage_count()?,
        embedded,
        changed: plan.changed.len(),
        removed: plan.removed.len(),
        skipped,
        rebuilt,
    })
}

/// What a sync found, file by file, before anything is written.
#[derive(Debug, Default)]
struct Plan {
    /// Files to re-chunk: new, edited, or the whole folder after a model change. The content
    /// is `None` when the file was read and skipped (empty, not UTF-8, scanned, encrypted).
    changed: Vec<(FileRecord, Option<Content>)>,
    /// Files with the same content whose size or time changed: only the record is written.
    refreshed: Vec<FileRecord>,
    /// Files that were indexed and are gone or no longer part of the collection.
    removed: Vec<String>,
    /// Files that are indexed after this sync.
    indexed: usize,
}

impl Plan {
    fn commit(&self, passages: Vec<(Entry, String)>, model: &str, chunking: &str) -> Commit {
        let drop_files = self
            .removed
            .iter()
            .cloned()
            .chain(self.changed.iter().map(|(record, _)| record.path.clone()))
            .collect();
        let files = self
            .changed
            .iter()
            .map(|(record, _)| record.clone())
            .chain(self.refreshed.iter().cloned())
            .collect();
        Commit {
            drop_files,
            passages,
            files,
            model: model.to_owned(),
            chunking: chunking.to_owned(),
        }
    }
}

/// The text of a file, ready to be split into passages.
#[derive(Debug, PartialEq, Eq)]
enum Content {
    /// Markdown or plain text.
    Text(String),
    /// A PDF's paragraphs, each with the page it starts on.
    Pages(Vec<Paragraph>),
}

/// Compares the folder with the index. Only files whose size or time differ from the
/// record are read; of those, a file whose content hash is unchanged is only refreshed.
fn decide(
    candidates: &[Candidate],
    stored: &HashMap<String, FileRecord>,
    rebuild: bool,
    skipped: &mut Vec<(String, String)>,
    runner: &PdfRunner,
) -> Plan {
    let present: HashSet<&str> = candidates.iter().map(|c| c.rel.as_str()).collect();
    let mut plan = Plan {
        removed: stored
            .keys()
            .filter(|path| !present.contains(path.as_str()))
            .cloned()
            .collect(),
        ..Plan::default()
    };
    plan.removed.sort();
    for candidate in candidates {
        let row = stored.get(&candidate.rel);
        match row {
            Some(row) if !rebuild && same_stat(row, candidate) => {
                if let Some(reason) = &row.skipped {
                    skipped.push((candidate.rel.clone(), reason.clone()));
                } else {
                    plan.indexed += 1;
                }
            }
            _ => read_candidate(candidate, row, rebuild, &mut plan, skipped, runner),
        }
    }
    plan
}

fn same_stat(row: &FileRecord, candidate: &Candidate) -> bool {
    row.size == candidate.size && row.mtime_ns == candidate.mtime_ns
}

/// Reads one file whose metadata differs from its record and sorts it into the plan. A file
/// whose content hash is the same as its record, and that was indexed, is not parsed again.
fn read_candidate(
    candidate: &Candidate,
    row: Option<&FileRecord>,
    rebuild: bool,
    plan: &mut Plan,
    skipped: &mut Vec<(String, String)>,
    runner: &PdfRunner,
) {
    let bytes = match fs::read(&candidate.path) {
        Ok(bytes) => bytes,
        Err(err) => {
            let reason = format!("unreadable: {err}");
            skipped.push((candidate.rel.clone(), reason.clone()));
            let record = record_for(candidate, String::new(), Some(reason));
            plan.changed.push((record, None));
            return;
        }
    };
    let hash = index::sha256_hex(&bytes);
    let same_content = row.is_some_and(|row| row.sha256 == hash && row.skipped.is_none());
    if same_content && !rebuild {
        plan.refreshed.push(record_for(candidate, hash, None));
        plan.indexed += 1;
        return;
    }
    match content_of(candidate, &bytes, runner) {
        Err(reason) => {
            skipped.push((candidate.rel.clone(), reason.clone()));
            plan.changed
                .push((record_for(candidate, hash, Some(reason)), None));
        }
        Ok(content) => {
            plan.changed
                .push((record_for(candidate, hash, None), Some(content)));
            plan.indexed += 1;
        }
    }
}

/// The content of a file to index, or the reason it is skipped.
fn content_of(
    candidate: &Candidate,
    bytes: &[u8],
    runner: &PdfRunner,
) -> std::result::Result<Content, String> {
    match scan::kind_of(&candidate.path) {
        Some(Kind::Pdf) => pdf_content(candidate, runner),
        _ => text_of(bytes).map(Content::Text).map_err(str::to_owned),
    }
}

/// The paragraphs of a PDF, read in a child process; or the reason it is skipped.
fn pdf_content(candidate: &Candidate, runner: &PdfRunner) -> std::result::Result<Content, String> {
    match runner.extract(&candidate.path)? {
        PdfText::Pages(pages) => {
            let paragraphs = clean(&pages);
            if paragraphs.is_empty() {
                Err(SCANNED.to_owned())
            } else {
                Ok(Content::Pages(paragraphs))
            }
        }
        PdfText::Scanned => Err(SCANNED.to_owned()),
        PdfText::Encrypted => Err("encrypted".to_owned()),
    }
}

fn record_for(candidate: &Candidate, sha256: String, skipped: Option<String>) -> FileRecord {
    FileRecord {
        path: candidate.rel.clone(),
        size: candidate.size,
        mtime_ns: candidate.mtime_ns,
        sha256,
        skipped,
    }
}

/// The text of a file, or the reason it cannot be indexed.
fn text_of(bytes: &[u8]) -> std::result::Result<String, &'static str> {
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| "not UTF-8")?;
    if text.trim().is_empty() {
        return Err("empty");
    }
    Ok(text)
}

/// Splits every changed file into passages, each with the hash of its text.
fn chunk_changed(
    changed: &[(FileRecord, Option<Content>)],
    config: &Config,
) -> Result<Vec<(Entry, String)>> {
    let limits = Limits {
        max_chars: config.max_passage_chars,
        overlap_chars: config.overlap_chars,
    };
    let mut passages = Vec::new();
    for (record, content) in changed {
        let Some(content) = content else { continue };
        let parts = match content {
            Content::Text(text) => match scan::kind_of(Path::new(&record.path)) {
                Some(Kind::Markdown) => chunk_markdown(text, &limits)?,
                _ => chunk_text(text, &limits)?,
            },
            Content::Pages(paragraphs) => chunk_pages(paragraphs, &limits)?,
        };
        for part in parts {
            let hash = index::sha256_hex(part.text.as_bytes());
            let entry = Entry {
                file: record.path.clone(),
                passage: part,
            };
            passages.push((entry, hash));
        }
    }
    Ok(passages)
}

/// Embeds the texts that have no vector for `model` yet, storing each batch as it is done.
/// Returns how many were embedded.
fn embed_missing(
    index: &mut Index,
    embedder: &mut dyn Embedder,
    passages: &[(Entry, String)],
    model: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<usize> {
    let cached = index.cached_hashes(model)?;
    let mut queued = HashSet::new();
    let missing: Vec<(&str, &str)> = passages
        .iter()
        .filter(|(_, hash)| !cached.contains(hash) && queued.insert(hash.as_str()))
        .map(|(entry, hash)| (hash.as_str(), entry.passage.text.as_str()))
        .collect();
    embed_batches(index, embedder, &missing, model, progress)?;
    Ok(missing.len())
}

fn embed_batches(
    index: &mut Index,
    embedder: &mut dyn Embedder,
    missing: &[(&str, &str)],
    model: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let total = missing.len();
    let started = Instant::now();
    let mut done = 0;
    for batch in missing.chunks(EMBED_BATCH) {
        let texts: Vec<&str> = batch.iter().map(|(_, text)| *text).collect();
        let vectors = embedder.embed_passages(&texts)?;
        if vectors.len() != batch.len() {
            return Err(Error::Internal(format!(
                "the model returned {} vectors for {} passages",
                vectors.len(),
                batch.len()
            )));
        }
        let items: Vec<(&str, &[f32])> = batch
            .iter()
            .zip(&vectors)
            .map(|((hash, _), vector)| (*hash, vector.as_slice()))
            .collect();
        index.store_vectors(model, &items)?;
        done += batch.len();
        progress(Progress::Embed {
            done,
            total,
            eta_secs: eta(started.elapsed(), done, total),
        });
    }
    Ok(())
}

/// Seconds left, estimated from the average time per passage so far.
#[must_use]
pub fn eta(elapsed: Duration, done: usize, total: usize) -> Option<u64> {
    if done == 0 || done > total {
        return None;
    }
    // Milliseconds per passage so far, times the passages left, rounded to whole seconds.
    let left = u128::try_from(total - done).ok()?;
    let done = u128::try_from(done).ok()?;
    let per_second = elapsed.as_millis().checked_mul(left)?;
    let seconds = per_second
        .checked_add(done * 500)?
        .checked_div(done * 1000)?;
    u64::try_from(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eta_scales_the_average_time_per_passage() {
        assert_eq!(eta(Duration::from_secs(10), 5, 25), Some(40));
        assert_eq!(eta(Duration::from_secs(10), 0, 25), None);
        assert_eq!(eta(Duration::from_secs(10), 25, 25), Some(0));
    }

    #[test]
    fn empty_and_non_utf8_files_are_skipped_with_a_reason() {
        assert_eq!(text_of(b"  \n"), Err("empty"));
        assert_eq!(text_of(&[0xff, 0xfe]), Err("not UTF-8"));
        assert_eq!(text_of(b"hello"), Ok("hello".to_owned()));
    }
}
