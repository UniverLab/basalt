//! `sync`: read the folder, split its files into passages, rebuild the index.

use std::fs;
use std::path::{Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use std::time::{Duration, Instant};

use crate::chunk::{chunk_markdown, chunk_text, Passage};
use crate::config::{self, Config};
use crate::embed::{self, fetch::HttpFetcher, Embedder};
use crate::error::Result;
use crate::index::{Entry, Index};
use crate::plan::Limits;
use crate::Progress;

/// Passages per call to the embedder; progress is reported after each.
const EMBED_BATCH: usize = 16;

/// What a sync read, stored and skipped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub files_read: usize,
    pub passages: usize,
    /// Relative path and reason, for every file that was not indexed.
    pub skipped: Vec<(String, String)>,
}

/// Reads every Markdown and plain text file under `root`, embeds each passage and
/// rebuilds the index. The model is loaded before the index is touched, so a missing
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
    sync_with(root, &mut embedder, progress)
}

/// Like [`sync`], with the embedder given by the caller. Tests use this with a fake.
pub fn sync_with(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    let config = config::load(root)?;
    let mut report = SyncReport::default();
    let mut entries = Vec::new();
    for item in walk(root) {
        match item {
            Ok(path) => index_file(root, &path, &config, &mut report, &mut entries)?,
            Err((path, reason)) => report.skipped.push((relative(root, &path), reason)),
        }
    }
    let texts: Vec<&str> = entries.iter().map(|e| e.passage.text.as_str()).collect();
    let vectors = embed_all(embedder, &texts, progress)?;
    let mut index = Index::open(root)?;
    index.replace_all(&entries, &vectors, embedder.model_id())?;
    report.passages = entries.len();
    Ok(report)
}

/// Embeds every text in batches, reporting progress and an estimate of the time left.
fn embed_all(
    embedder: &mut dyn Embedder,
    texts: &[&str],
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<Vec<f32>>> {
    let total = texts.len();
    let started = Instant::now();
    let mut vectors = Vec::with_capacity(total);
    for batch in texts.chunks(EMBED_BATCH) {
        vectors.extend(embedder.embed_passages(batch)?);
        let done = vectors.len();
        progress(Progress::Embed {
            done,
            total,
            eta_secs: eta(started.elapsed(), done, total),
        });
    }
    Ok(vectors)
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

/// Files under `root` in a stable order; dot-folders such as `.basalt` are skipped.
/// Errors carry the path and the reason.
fn walk(root: &Path) -> Vec<std::result::Result<PathBuf, (PathBuf, String)>> {
    let mut items = Vec::new();
    let walker = WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| !is_hidden_dir(entry));
    for entry in walker {
        match entry {
            Ok(entry) if entry.file_type().is_file() => items.push(Ok(entry.into_path())),
            Ok(_) => {}
            Err(err) => {
                let path = err.path().unwrap_or(root).to_path_buf();
                items.push(Err((path, format!("unreadable: {err}"))));
            }
        }
    }
    items
}

fn is_hidden_dir(entry: &DirEntry) -> bool {
    entry.depth() > 0
        && entry.file_type().is_dir()
        && entry.file_name().to_string_lossy().starts_with('.')
}

fn index_file(
    root: &Path,
    path: &Path,
    config: &Config,
    report: &mut SyncReport,
    entries: &mut Vec<Entry>,
) -> Result<()> {
    let file = relative(root, path);
    let markdown = match kind_of(path) {
        Some(markdown) => markdown,
        None => {
            skip(report, file, "unsupported type");
            return Ok(());
        }
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            skip(report, file, &format!("unreadable: {err}"));
            return Ok(());
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        skip(report, file, "not UTF-8");
        return Ok(());
    };
    if text.trim().is_empty() {
        skip(report, file, "empty");
        return Ok(());
    }
    let limits = Limits {
        max_chars: config.max_passage_chars,
        overlap_chars: config.overlap_chars,
    };
    let passages: Vec<Passage> = if markdown {
        chunk_markdown(&text, &limits)?
    } else {
        chunk_text(&text, &limits)?
    };
    report.files_read += 1;
    entries.extend(passages.into_iter().map(|passage| Entry {
        file: file.clone(),
        passage,
    }));
    Ok(())
}

/// `Some(true)` for Markdown, `Some(false)` for plain text, `None` for anything else.
fn kind_of(path: &Path) -> Option<bool> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "md" => Some(true),
        "txt" => Some(false),
        _ => None,
    }
}

fn skip(report: &mut SyncReport, file: String, reason: &str) {
    report.skipped.push((file, reason.to_owned()));
}

/// Path relative to the collection root, with `/` separators.
#[must_use]
pub fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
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
}
