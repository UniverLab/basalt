//! `import canopy`: starts a Basamento collection in each folder Canopy indexes, carries its
//! exclusions over, and syncs each one. Canopy's files are only read. Running it again
//! does nothing to folders that are already collections.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::canopy::{self, Translated};
use crate::config::{Config, CONFIG_FILE};
use crate::error::{Error, Result};
use crate::init::init;
use crate::registry::{default_name, Registry};
use crate::scan::{scan, IGNORE_FILE};
use crate::summary::sync_summary;
use crate::sync::SyncReport;

/// First line appended to a folder's `.ragignore` for the carried-over exclusions.
pub const HEADER: &str = "# Imported from Canopy ragignore";

/// The last line of every import: how to give Basamento to an agent.
pub const NEXT_STEP: &str =
    "To add Basamento to your agent, run: basamento mcp --config claude (or codex, gemini, generic).";

/// What happens to one Canopy folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// The folder becomes a collection with this name.
    Create {
        /// The folder.
        folder: PathBuf,
        /// The collection name.
        name: String,
    },
    /// The folder is left alone; `reason` says why.
    Skip {
        /// The folder.
        folder: PathBuf,
        /// Why it was left out.
        reason: String,
    },
}

/// What an import would do. Building it writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Files to import, each with where it goes.
    pub items: Vec<Item>,
    /// Gitignore lines written into every new collection's `.ragignore`.
    pub lines: Vec<String>,
    /// Canopy patterns that cannot be carried over, each with the reason.
    pub untranslated: Vec<(String, String)>,
}

/// What became of one folder when the plan was applied.
#[derive(Debug)]
pub enum Outcome {
    /// The collection was created and synced, with its report.
    Imported {
        /// The folder.
        folder: PathBuf,
        /// The collection name.
        name: String,
        /// What the sync did.
        report: SyncReport,
    },
    /// The folder was left out, with the reason.
    Skipped {
        /// The folder.
        folder: PathBuf,
        /// Why it was left out.
        reason: String,
    },
    /// The folder could not be imported, with the message.
    Failed {
        /// The folder.
        folder: PathBuf,
        /// What went wrong.
        message: String,
    },
}

/// How much an import is about to read: files in the new collections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// Files that would be imported.
    pub files: usize,
    /// Collections that would be created.
    pub collections: usize,
}

/// Reads Canopy in `canopy_dir` and plans the import against `registry`. `None` when there
/// is no Canopy configuration. Writes nothing.
pub fn plan(canopy_dir: &Path, registry: &Registry) -> Result<Option<Plan>> {
    let Some(source) = canopy::read(canopy_dir)? else {
        return Ok(None);
    };
    let Translated {
        lines,
        untranslated,
    } = canopy::translate_all(&source.patterns);
    // A scratch copy, so that two folders with the same base name get different names.
    let mut scratch = registry.clone();
    let mut items = Vec::new();
    for folder in &source.folders {
        items.push(item_for(folder, &mut scratch)?);
    }
    Ok(Some(Plan {
        items,
        lines,
        untranslated,
    }))
}

/// The item for one folder: a collection to create, or the reason to skip it.
fn item_for(folder: &Path, scratch: &mut Registry) -> Result<Item> {
    let skip = |reason: &str| Item::Skip {
        folder: folder.to_path_buf(),
        reason: reason.to_owned(),
    };
    if !folder.is_dir() {
        return Ok(skip("the folder is missing"));
    }
    let canonical = fs::canonicalize(folder).map_err(|source| io_error(folder, source))?;
    if let Some(name) = scratch.name_of(&canonical) {
        return Ok(skip(&format!("already a collection, named {name}")));
    }
    if canonical.join(CONFIG_FILE).is_file() {
        return Ok(skip("it already has a basamento.toml"));
    }
    let name = free_name(scratch, &canonical)?;
    Ok(Item::Create {
        folder: canonical,
        name,
    })
}

/// The folder's own name if no collection holds it, else the first free `name-N`.
fn free_name(registry: &mut Registry, folder: &Path) -> Result<String> {
    let name = default_name(folder);
    match registry.register(&name, folder) {
        Ok(_) => Ok(name),
        Err(Error::NameTaken { suggestion, .. }) => {
            registry.register(&suggestion, folder)?;
            Ok(suggestion)
        }
        Err(other) => Err(other),
    }
}

/// Applies the plan: for each folder to create, starts the collection, appends the
/// exclusions to its `.ragignore`, registers it, and calls `sync_fn` on it. A folder that
/// fails is recorded and the others still run. Skipped folders are reported as they are.
pub fn apply(
    plan: &Plan,
    registry: &mut Registry,
    sync_fn: &mut dyn FnMut(&Path) -> Result<SyncReport>,
) -> Vec<Outcome> {
    plan.items
        .iter()
        .map(|item| match item {
            Item::Skip { folder, reason } => Outcome::Skipped {
                folder: folder.clone(),
                reason: reason.clone(),
            },
            Item::Create { folder, name } => {
                match import_one(folder, name, &plan.lines, registry, sync_fn) {
                    Ok(report) => Outcome::Imported {
                        folder: folder.clone(),
                        name: name.clone(),
                        report,
                    },
                    Err(err) => Outcome::Failed {
                        folder: folder.clone(),
                        message: err.to_string(),
                    },
                }
            }
        })
        .collect()
}

fn import_one(
    folder: &Path,
    name: &str,
    lines: &[String],
    registry: &mut Registry,
    sync_fn: &mut dyn FnMut(&Path) -> Result<SyncReport>,
) -> Result<SyncReport> {
    registry.register(name, folder)?;
    if let Err(err) = prepare(folder, lines, registry) {
        // Not saved yet, so only the in-memory entry is undone.
        let _ = registry.forget(name);
        return Err(err);
    }
    sync_fn(folder)
}

/// Starts the collection, writes the exclusions, and saves the registry.
fn prepare(folder: &Path, lines: &[String], registry: &Registry) -> Result<()> {
    init(folder)?;
    append_exclusions(folder, lines)?;
    registry.save()
}

/// Adds `lines` under [`HEADER`] to the folder's `.ragignore`, keeping what was there.
fn append_exclusions(folder: &Path, lines: &[String]) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let path = folder.join(IGNORE_FILE);
    let mut text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(source) => return Err(io_error(&path, source)),
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(HEADER);
    text.push('\n');
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    fs::write(&path, text).map_err(|source| io_error(&path, source))
}

/// How many files the new collections hold now, and how many collections there are.
#[must_use]
pub fn estimate(plan: &Plan) -> Estimate {
    let folders: Vec<&PathBuf> = plan
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Create { folder, .. } => Some(folder),
            Item::Skip { .. } => None,
        })
        .collect();
    let files = folders
        .iter()
        .map(|folder| scan(folder, &Config::default().source).0.len())
        .sum();
    Estimate {
        files,
        collections: folders.len(),
    }
}

/// The plan in words: each folder and what happens to it, the exclusions carried over,
/// and the patterns that were not.
#[must_use]
pub fn describe(plan: &Plan) -> String {
    let mut lines = Vec::new();
    if plan.items.is_empty() {
        lines.push("Canopy lists no folders to index.".to_owned());
    }
    for item in &plan.items {
        lines.push(match item {
            Item::Create { folder, name } => {
                format!("  {} becomes the collection {name}", folder.display())
            }
            Item::Skip { folder, reason } => {
                format!("  {} is skipped: {reason}", folder.display())
            }
        });
    }
    if !plan.lines.is_empty() {
        lines.push(format!(
            "Exclusions carried over to each new collection: {}",
            plan.lines.join(", ")
        ));
    }
    if !plan.untranslated.is_empty() {
        lines
            .push("Not carried over (Basamento takes only plain names and extensions):".to_owned());
        lines.extend(
            plan.untranslated
                .iter()
                .map(|(pattern, reason)| format!("  {pattern}: {reason}")),
        );
    }
    lines.join("\n") + "\n"
}

/// Files per minute assumed when giving the time before a sync starts. A planning figure for
/// a laptop CPU, not a measurement; the real pace is shown while the sync runs.
const FILES_PER_MINUTE: usize = 30;

/// Rough minutes to embed `files` files at [`FILES_PER_MINUTE`]; at least one.
#[must_use]
pub fn rough_minutes(files: usize) -> usize {
    files.div_ceil(FILES_PER_MINUTE).max(1)
}

/// The notice printed before anything is read: why, how much, and roughly how long.
#[must_use]
pub fn sync_notice(estimate: Estimate) -> String {
    format!(
        "Canopy's vectors are not reused, so every document is read and embedded again. \
         That is about {} files in {} collections: roughly {} minutes at about {} files a \
         minute. The first run also downloads the model. The real pace is shown as it runs.\n",
        estimate.files,
        estimate.collections,
        rough_minutes(estimate.files),
        FILES_PER_MINUTE
    )
}

/// What the apply step did, one line per imported or failed folder.
#[must_use]
pub fn describe_outcomes(outcomes: &[Outcome]) -> String {
    let mut lines = Vec::new();
    for outcome in outcomes {
        match outcome {
            Outcome::Imported {
                folder,
                name,
                report,
            } => lines.push(format!(
                "Imported {} as {name}. {}",
                folder.display(),
                sync_summary(report)
            )),
            Outcome::Failed { folder, message } => {
                lines.push(format!("Could not import {}: {message}", folder.display()))
            }
            Outcome::Skipped { .. } => {}
        }
    }
    let imported = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, Outcome::Imported { .. }))
        .count();
    lines.push(format!(
        "Imported {imported} of {} folders.",
        outcomes.len()
    ));
    lines.join("\n") + "\n"
}

fn io_error(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_states_a_rough_duration_from_the_file_count() {
        assert_eq!(rough_minutes(0), 1);
        assert_eq!(rough_minutes(30), 1);
        assert_eq!(rough_minutes(31), 2);
        assert_eq!(rough_minutes(900), 30);
        let text = sync_notice(Estimate {
            files: 900,
            collections: 2,
        });
        assert!(text.contains("about 900 files in 2 collections"));
        assert!(text.contains("roughly 30 minutes"));
        assert!(text.contains("vectors are not reused"));
    }
}
