//! `sync`: read the folder, split its files into passages, rebuild the index.

use std::fs;
use std::path::{Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use crate::chunk::{chunk_markdown, chunk_text, Passage};
use crate::config::{self, Config};
use crate::error::Result;
use crate::index::{Entry, Index};

/// What a sync read, stored and skipped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub files_read: usize,
    pub passages: usize,
    /// Relative path and reason, for every file that was not indexed.
    pub skipped: Vec<(String, String)>,
}

/// Reads every Markdown and plain text file under `root` and rebuilds the index.
pub fn sync(root: &Path) -> Result<SyncReport> {
    let config = config::load(root)?;
    let mut report = SyncReport::default();
    let mut entries = Vec::new();
    for item in walk(root) {
        match item {
            Ok(path) => index_file(root, &path, &config, &mut report, &mut entries),
            Err((path, reason)) => report.skipped.push((relative(root, &path), reason)),
        }
    }
    let mut index = Index::open(root)?;
    index.replace_all(&entries)?;
    report.passages = entries.len();
    Ok(report)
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
) {
    let file = relative(root, path);
    let markdown = match kind_of(path) {
        Some(markdown) => markdown,
        None => return skip(report, file, "unsupported type"),
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => return skip(report, file, &format!("unreadable: {err}")),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return skip(report, file, "not UTF-8");
    };
    if text.trim().is_empty() {
        return skip(report, file, "empty");
    }
    let passages: Vec<Passage> = if markdown {
        chunk_markdown(&text, config)
    } else {
        chunk_text(&text, config)
    };
    report.files_read += 1;
    entries.extend(passages.into_iter().map(|passage| Entry {
        file: file.clone(),
        passage,
    }));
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
