//! `status`: says whether a collection is ready, out of date or broken, and what to do about
//! it. It only reads: it never changes the index and never downloads anything.

use std::cmp::Reverse;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::commands_consent;
use crate::config::{self, Config};
use crate::contract::Store;
use crate::contract::{CHUNKING_KEY, MODEL_KEY};
use crate::error::Result;
use crate::freshness::count_pending;
use crate::index::index_file;
use crate::init::state_dir;
use crate::migrate::Layout;
use crate::pipeline::{self, DEFAULT_MODEL};

/// Version of the `--json` document.
pub const JSON_VERSION: u32 = 1;

/// The command that brings the index up to date with the folder.
const SYNC: &str = "basamento sync";

/// The command that replaces a damaged index with a new one.
const REBUILD: &str = "rm .basamento/index.db && basamento sync";
const UPDATE: &str = "update basamento";

/// How a collection stands. The worst problem decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Search works as expected. Warnings may still be listed.
    Ready,
    /// Search works on what is indexed, but a `sync` would change it.
    OutOfDate,
    /// Search cannot work until something is fixed.
    Broken,
}

impl Verdict {
    /// The word shown on the first line.
    fn word(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::OutOfDate => "out of date",
            Self::Broken => "broken",
        }
    }

    /// The value under `--json`.
    fn key(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::OutOfDate => "out_of_date",
            Self::Broken => "broken",
        }
    }
}

/// One thing wrong with the collection, and the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// How serious the problem is.
    pub verdict: Verdict,
    /// What is wrong, in one sentence.
    pub message: String,
    /// What to do about it.
    pub fix: String,
}

/// Everything `status` found. Built by [`status`], which changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// Files indexed (read without a skip reason).
    pub files: usize,
    /// Passages in the index.
    pub passages: usize,
    /// Files added, changed or removed since the last sync.
    pub pending: usize,
    /// Relative path and reason, for every file that was read and skipped.
    pub skipped: Vec<(String, String)>,
    /// Files that were read but produced no passages.
    pub empty_files: Vec<String>,
    /// Files whose YAML block could not be read: indexed without fields.
    pub unreadable: usize,
    /// Model named by `basamento.toml`; empty when that file cannot be read.
    pub model: String,
    /// Whether both model files are present in the Basamento home.
    pub downloaded: bool,
    /// Size of the index file, in bytes.
    pub index_bytes: u64,
    /// Size of the model files in the Basamento home, in bytes.
    pub models_bytes: u64,
    /// When the index file was last written: the last sync.
    pub last_sync: Option<SystemTime>,
    /// Worst first.
    pub problems: Vec<Problem>,
    /// What the store itself shows, as (label, value): empty for the SQLite index.
    pub store: Vec<(String, String)>,
}

impl Report {
    /// The verdict: that of the worst problem, or ready when there are none.
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        self.problems
            .iter()
            .map(|problem| problem.verdict)
            .max()
            .unwrap_or(Verdict::Ready)
    }

    /// The process exit code: 1 only when the collection is broken.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        u8::from(self.verdict() == Verdict::Broken)
    }

    /// The text for a person: a verdict line, the details, then each problem with its fix.
    #[must_use]
    pub fn render(&self) -> String {
        let mut lines = vec![self.headline()];
        lines.extend(self.details());
        for problem in &self.problems {
            lines.push(format!("- {}", problem.message));
            lines.push(format!("  fix: {}", problem.fix));
        }
        lines.join("\n") + "\n"
    }

    /// The same content as [`Report::render`], as one JSON document.
    #[must_use]
    pub fn to_json(&self) -> String {
        let last_sync = self
            .last_sync
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_secs());
        json!({
            "version": JSON_VERSION,
            "verdict": self.verdict().key(),
            "files": self.files,
            "passages": self.passages,
            "pending": self.pending,
            "model": {"name": self.model, "downloaded": self.downloaded},
            "index_bytes": self.index_bytes,
            "models_bytes": self.models_bytes,
            "last_sync": last_sync,
            "store": self.store.iter().cloned().collect::<std::collections::BTreeMap<String, String>>(),
            "skipped": self.skipped.iter().map(|(file, reason)| {
                json!({"file": file, "reason": reason})
            }).collect::<Vec<Value>>(),
            "empty_files": self.empty_files,
            "unreadable": self.unreadable,
            "problems": self.problems.iter().map(|problem| {
                json!({"verdict": problem.verdict.key(), "message": problem.message, "fix": problem.fix})
            }).collect::<Vec<Value>>(),
        })
        .to_string()
    }

    fn headline(&self) -> String {
        match self.problems.first() {
            Some(problem) => format!("{}: {}.", problem.verdict.word(), problem.message),
            None => format!(
                "ready: {} {}, {} {}.",
                self.files,
                plural(self.files, "file", "files"),
                self.passages,
                plural(self.passages, "passage", "passages")
            ),
        }
    }

    fn details(&self) -> Vec<String> {
        let model = if self.model.is_empty() {
            "unknown".to_owned()
        } else {
            self.model.clone()
        };
        let downloaded = if self.downloaded {
            "downloaded"
        } else {
            "not downloaded"
        };
        let last_sync = self.last_sync.map_or_else(|| "never".to_owned(), utc_text);
        let mut lines = vec![
            format!(
                "files: {}, passages: {}, pending: {}",
                self.files, self.passages, self.pending
            ),
            format!("model: {model} ({downloaded})"),
            format!(
                "size: index {}, shared models {}",
                size_text(self.index_bytes),
                size_text(self.models_bytes)
            ),
            format!("last sync: {last_sync}"),
        ];
        lines.extend(
            self.store
                .iter()
                .map(|(label, value)| format!("{label}: {value}")),
        );
        if !self.skipped.is_empty() {
            lines.push("skipped:".to_owned());
            lines.extend(
                self.skipped
                    .iter()
                    .map(|(file, reason)| format!("  {file}: {reason}")),
            );
        }
        if self.unreadable > 0 {
            lines.push(format!(
                "{} with an unreadable YAML block: indexed without fields",
                self.unreadable
            ));
        }
        if !self.empty_files.is_empty() {
            lines.push("no passages:".to_owned());
            lines.extend(self.empty_files.iter().map(|file| format!("  {file}")));
        }
        lines
    }
}

/// Looks at the collection at `root` and the Basamento home at `home`, and reports on it.
/// Infallible: a check that cannot run becomes a problem of the report. Reads only.
#[must_use]
pub fn status(root: &Path, home: &Path) -> Report {
    status_in(root, None, home)
}

/// Like [`status`], for the environment `env`: its settings and its index.
#[must_use]
pub fn status_in(root: &Path, env: Option<&str>, home: &Path) -> Report {
    let footprint = pipeline::model_footprint(home);
    let mut report = Report {
        downloaded: footprint.downloaded,
        models_bytes: footprint.bytes,
        ..Report::default()
    };
    match config::load_env(root, env) {
        Ok(config) => {
            report.model = config.embed.model.clone();
            check_model_supported(&config, &mut report);
            if config.store.is_shared() {
                check_store(root, env, &config, &mut report);
            } else {
                check_index(root, env, &config, &mut report);
            }
            check_commands(root, &config, &mut report);
        }
        Err(err) => report.problems.push(problem(
            Verdict::Broken,
            err.to_string(),
            "fix basamento.toml, then run basamento sync",
        )),
    }
    report
        .problems
        .sort_by_key(|problem| Reverse(problem.verdict));
    report
}

/// The Postgres store `[store]` names: its connection, extension and table size, and the same
/// content checks the SQLite index gets. Before the first sync the tables do not exist yet.
fn check_store(root: &Path, env: Option<&str>, config: &Config, report: &mut Report) {
    let collection = pipeline::collection_key(root, &config.store, env);
    let outcome = pipeline::open_existing_store(&config.store, &collection, &state_dir(root, env))
        .and_then(|store| {
            if !store.prepared()? {
                report
                    .problems
                    .push(problem(Verdict::OutOfDate, "there is no index yet", SYNC));
                return Ok(());
            }
            report.store = store.report()?;
            check_contents(root, config, store.as_ref(), report)
        });
    if let Err(err) = outcome {
        report.problems.push(problem(
            Verdict::Broken,
            format!("the store cannot be read: {err}"),
            SYNC,
        ));
    }
}

/// Commands in `basamento.toml` that the person has not confirmed: their files stay out of the
/// index until a `sync` asks about them. A warning, since search works on what is indexed.
fn check_commands(root: &Path, config: &Config, report: &mut Report) {
    let has_commands = config.parse.runs_commands();
    if has_commands && !commands_consent::is_confirmed(root, &config.parse) {
        report.problems.push(problem(
            Verdict::Ready,
            "commands not confirmed, so files they read are left out of search",
            SYNC,
        ));
    }
}

fn problem(verdict: Verdict, message: impl Into<String>, fix: &str) -> Problem {
    Problem {
        verdict,
        message: message.into(),
        fix: fix.to_owned(),
    }
}

fn check_model_supported(config: &Config, report: &mut Report) {
    let known = crate::embed::catalogue::find(&config.embed.model).is_some()
        || config.embed.local.contains_key(&config.embed.model);
    if !known {
        report.problems.push(problem(
            Verdict::Broken,
            format!(
                "basamento.toml asks for model {}, which this version of basamento does not support",
                config.embed.model
            ),
            &format!("set model = \"{DEFAULT_MODEL}\" under [embed] in basamento.toml, then run basamento sync"),
        ));
    }
}

/// Reads the index's metadata; the index is opened only after its file is known to exist.
fn check_index(root: &Path, env: Option<&str>, config: &Config, report: &mut Report) {
    let state = state_dir(root, env);
    let path = index_file(&state);
    let Ok(meta) = fs::metadata(&path) else {
        report
            .problems
            .push(problem(Verdict::OutOfDate, "there is no index yet", SYNC));
        return;
    };
    report.index_bytes = meta.len();
    report.last_sync = meta.modified().ok();
    let outcome = pipeline::open_read_only(&state)
        .and_then(|index| check_contents(root, config, index.as_ref(), report));
    if let Err(err) = outcome {
        report.problems.push(problem(
            Verdict::Broken,
            format!("the index cannot be read: {err}"),
            REBUILD,
        ));
    }
}

/// Checks what the index holds against the folder and `basamento.toml`. The layout comes first,
/// because an older layout may not have the tables the other checks read.
fn check_contents(
    root: &Path,
    config: &Config,
    index: &dyn Store,
    report: &mut Report,
) -> Result<()> {
    match index.layout()? {
        Layout::Current => {}
        Layout::Older(_) => {
            report.problems.push(problem(
                Verdict::OutOfDate,
                "the index was made by an older version of basamento",
                SYNC,
            ));
            return Ok(());
        }
        Layout::Newer(_) => {
            report.problems.push(problem(
                Verdict::Broken,
                "the index was made by a newer version of basamento",
                UPDATE,
            ));
            return Ok(());
        }
    }
    check_index_model(config, index, report)?;
    check_chunking(config, index, report)?;
    check_pending(root, config, index, report)?;
    check_files(index, report)
}

fn check_index_model(config: &Config, index: &dyn Store, report: &mut Report) -> Result<()> {
    let stored = index.meta_get(MODEL_KEY)?;
    let configured = crate::embed::identity(&config.embed)?;
    let message = match stored.as_deref() {
        Some(model) if model == configured => return Ok(()),
        Some(model) => format!(
            "the index was made with model {model}, but basamento.toml asks for {configured}"
        ),
        None => "the index records no model yet".to_owned(),
    };
    report
        .problems
        .push(problem(Verdict::OutOfDate, message, SYNC));
    Ok(())
}

fn check_chunking(config: &Config, index: &dyn Store, report: &mut Report) -> Result<()> {
    let wanted = config::chunking_text(&config.chunk);
    let stored = index.meta_get(CHUNKING_KEY)?;
    if stored.as_deref() == Some(wanted.as_str()) {
        return Ok(());
    }
    let stored = stored.unwrap_or_else(|| "unknown settings".to_owned());
    report.problems.push(problem(
        Verdict::OutOfDate,
        format!("the index was split with {stored}, but basamento.toml asks for {wanted}"),
        SYNC,
    ));
    Ok(())
}

/// Compares names, sizes and times with the folder, as `query` does. No file is read.
fn check_pending(
    root: &Path,
    config: &Config,
    index: &dyn Store,
    report: &mut Report,
) -> Result<()> {
    let listing = pipeline::listing(root, &config.source)?;
    report.pending = count_pending(&listing.items, &index.files()?);
    if report.pending > 0 {
        report.problems.push(problem(
            Verdict::OutOfDate,
            format!(
                "{} {} changed, added or removed since the last sync",
                report.pending,
                plural(report.pending, "file", "files")
            ),
            SYNC,
        ));
    }
    Ok(())
}

/// Files that were skipped, and files that produced no passages: warnings, not failures.
fn check_files(index: &dyn Store, report: &mut Report) -> Result<()> {
    let rows = index.files()?;
    report.skipped = rows
        .iter()
        .filter_map(|row| row.skipped.clone().map(|reason| (row.path.clone(), reason)))
        .collect();
    report.files = rows.iter().filter(|row| row.skipped.is_none()).count();
    report.passages = index.counts()?.passages;
    report.empty_files = index.empty_files()?;
    report.unreadable = index.unreadable_count()?;
    if !report.skipped.is_empty() {
        let count = report.skipped.len();
        report.problems.push(problem(
            Verdict::Ready,
            format!(
                "{count} {} skipped, so search cannot find {}",
                plural(count, "file was", "files were"),
                plural(count, "it", "them")
            ),
            "move them out of the folder or add them to .ragignore, then run basamento sync",
        ));
    }
    if !report.empty_files.is_empty() {
        let count = report.empty_files.len();
        report.problems.push(problem(
            Verdict::Ready,
            format!(
                "{count} {} no passages",
                plural(count, "file has", "files have")
            ),
            "add text to them, or add them to .ragignore, then run basamento sync",
        ));
    }
    Ok(())
}

/// `one` when `count` is 1, otherwise `many`.
fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

/// A size with one decimal in the largest unit that keeps it at 1 or more, in binary steps.
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut value = bytes;
    let mut rest = 0;
    let mut unit = 0;
    while value >= 1024 && unit < UNITS.len() - 1 {
        rest = value % 1024;
        value /= 1024;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        let name = UNITS.get(unit).copied().unwrap_or("GB");
        format!("{value}.{} {name}", rest * 10 / 1024)
    }
}

/// `YYYY-MM-DD HH:MM UTC` for a time.
fn utc_text(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let (year, month, day) = civil_from_days(days);
    let minute_of_day = (secs % 86_400) / 60;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minute_of_day / 60,
        minute_of_day % 60
    )
}

/// Year, month and day for a count of days since 1970-01-01 (proleptic Gregorian calendar).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_dates_are_computed_from_the_epoch() {
        assert_eq!(utc_text(UNIX_EPOCH), "1970-01-01 00:00 UTC");
        let later = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        assert_eq!(utc_text(later), "2023-11-14 22:13 UTC");
    }

    #[test]
    fn sizes_use_binary_steps_with_one_decimal() {
        assert_eq!(size_text(512), "512 bytes");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn the_worst_problem_decides_the_verdict_and_the_exit_code() {
        let mut report = Report::default();
        assert_eq!(report.verdict(), Verdict::Ready);
        report.problems.push(problem(Verdict::OutOfDate, "x", SYNC));
        assert_eq!(report.verdict(), Verdict::OutOfDate);
        assert_eq!(report.exit_code(), 0);
        report.problems.push(problem(Verdict::Broken, "y", SYNC));
        assert_eq!(report.verdict(), Verdict::Broken);
        assert_eq!(report.exit_code(), 1);
    }
}
