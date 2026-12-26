//! `scan`: the files of a collection, found from their names and metadata alone.
//!
//! Hidden files and folders, `.git`, `node_modules`, `target` and `.basamento` are never
//! visited. `.ragignore` at the root excludes more, with `.gitignore` syntax. Files that
//! git ignores are visited unless `basamento.toml` sets `respect_gitignore`.

use std::fs;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, WalkBuilder};

use crate::config;
use crate::contract::{Item, Listing, Source};
use crate::error::Error;

/// File name, at the collection root, of the exclusion rules.
pub const IGNORE_FILE: &str = ".ragignore";

/// A file that could be indexed, with the metadata that tells whether it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Path relative to the collection root, with `/` separators.
    pub rel: String,
    /// Path of the file.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: i64,
    /// Modification time, in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
}

/// Relative path and reason, for every file that was not indexed.
pub type Skipped = Vec<(String, String)>;

/// Every Markdown, plain text and PDF file under `root`, in a stable order, and the files
/// that were skipped with the reason. Nothing is read, only listed and stat'ed.
#[must_use]
pub fn scan(root: &Path, source: &config::Source) -> (Vec<Candidate>, Skipped) {
    scan_with(root, source, &[])
}

/// Like [`scan`], also listing the files whose extension is in `extra` (those a command reads).
#[must_use]
pub fn scan_with(
    root: &Path,
    source: &config::Source,
    extra: &[String],
) -> (Vec<Candidate>, Skipped) {
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    for item in walker(root, source) {
        visit(root, item, extra, &mut found, &mut skipped);
    }
    (found, skipped)
}

/// How a file's text is read: Markdown and plain text directly, PDF through a child process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Markdown files, read directly.
    Markdown,
    /// Plain text, read directly.
    Text,
    /// PDF files, read through a child process.
    Pdf,
}

/// The kind of a file, from its extension; `None` for anything that is not indexed.
#[must_use]
pub fn kind_of(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "md" => Some(Kind::Markdown),
        "txt" => Some(Kind::Text),
        "pdf" => Some(Kind::Pdf),
        _ => None,
    }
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

fn walker(root: &Path, source: &config::Source) -> ignore::Walk {
    let rules = ragignore(root);
    let git = source.respect_gitignore;
    WalkBuilder::new(root)
        .hidden(true)
        .ignore(false)
        .parents(git)
        .git_ignore(git)
        .git_global(git)
        .git_exclude(git)
        .require_git(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |entry| !is_build_folder(entry) && !is_excluded(rules.as_ref(), entry))
        .build()
}

/// The `.ragignore` rules, anchored at the collection root; `None` when there are none.
fn ragignore(root: &Path) -> Option<Gitignore> {
    let rules = root.join(IGNORE_FILE);
    if !rules.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(root);
    // A rule that does not parse is left out; the other rules still apply.
    builder.add(rules);
    builder.build().ok()
}

fn is_excluded(rules: Option<&Gitignore>, entry: &DirEntry) -> bool {
    let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
    rules.is_some_and(|rules| {
        entry.depth() > 0
            && rules
                .matched_path_or_any_parents(entry.path(), is_dir)
                .is_ignore()
    })
}

fn is_build_folder(entry: &DirEntry) -> bool {
    entry.depth() > 0
        && entry.file_type().is_some_and(|kind| kind.is_dir())
        && matches!(entry.file_name().to_str(), Some("node_modules" | "target"))
}

fn visit(
    root: &Path,
    item: Result<DirEntry, ignore::Error>,
    extra: &[String],
    found: &mut Vec<Candidate>,
    skipped: &mut Skipped,
) {
    let entry = match item {
        Ok(entry) => entry,
        Err(err) => {
            let rel = match &err {
                ignore::Error::WithPath { path, .. } => relative(root, path),
                _ => ".".to_owned(),
            };
            skipped.push((rel, format!("unreadable: {err}")));
            return;
        }
    };
    if entry.depth() == 0 || !entry.file_type().is_some_and(|kind| kind.is_file()) {
        return;
    }
    let rel = relative(root, entry.path());
    if kind_of(entry.path()).is_none() && !has_extension(entry.path(), extra) {
        skipped.push((rel, "unsupported type".to_owned()));
        return;
    }
    match entry.metadata() {
        Ok(meta) => found.push(Candidate {
            rel,
            path: entry.path().to_path_buf(),
            size: size_of(&meta),
            mtime_ns: mtime_ns(&meta),
        }),
        Err(err) => skipped.push((rel, format!("unreadable: {err}"))),
    }
}

fn size_of(meta: &Metadata) -> i64 {
    i64::try_from(meta.len()).unwrap_or(i64::MAX)
}

/// Modification time in nanoseconds since the Unix epoch; 0 when the system has none.
fn mtime_ns(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_nanos()).ok())
        .unwrap_or(0)
}

/// The local folder as a [`Source`]: the files found by [`scan`], read from disk.
#[derive(Debug, Clone)]
pub struct LocalFolder<'a> {
    root: &'a Path,
    source: &'a config::Source,
    extra: Vec<String>,
}

impl<'a> LocalFolder<'a> {
    #[must_use]
    /// Scans the folder of a local source.
    pub fn new(root: &'a Path, source: &'a config::Source) -> Self {
        Self {
            root,
            source,
            extra: Vec::new(),
        }
    }

    /// Also lists the files with these extensions, lowercase and without the dot.
    #[must_use]
    pub fn with_extensions(mut self, extra: &[String]) -> Self {
        self.extra = extra.to_vec();
        self
    }
}

/// Whether the extension of `path` is one of `extra` (compared without case).
pub(crate) fn has_extension(path: &Path, extra: &[String]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| extra.iter().any(|wanted| wanted.eq_ignore_ascii_case(ext)))
}

impl Source for LocalFolder<'_> {
    fn list(&self) -> crate::error::Result<Listing> {
        let (found, skipped) = scan_with(self.root, self.source, &self.extra);
        Ok(Listing {
            items: found
                .into_iter()
                .map(|candidate| Item {
                    rel: candidate.rel,
                    size: candidate.size,
                    mark: candidate.mtime_ns.to_string(),
                })
                .collect(),
            skipped,
        })
    }

    fn read(&self, rel: &str) -> crate::error::Result<Vec<u8>> {
        let path = self.root.join(rel);
        fs::read(&path).map_err(|source| Error::Io { path, source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_markdown_and_text_are_kinds_of_text() {
        assert_eq!(kind_of(Path::new("a/b.MD")), Some(Kind::Markdown));
        assert_eq!(kind_of(Path::new("notes.txt")), Some(Kind::Text));
        assert_eq!(kind_of(Path::new("paper.PDF")), Some(Kind::Pdf));
        assert_eq!(kind_of(Path::new("pic.png")), None);
        assert_eq!(kind_of(Path::new("README")), None);
    }

    #[test]
    fn relative_paths_use_slashes() {
        assert_eq!(relative(Path::new("/r"), Path::new("/r/a/b.md")), "a/b.md");
    }
}
