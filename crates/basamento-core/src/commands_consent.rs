//! Confirmation of the `[parse]` commands. `~/.basamento/consent.toml` keeps, for each collection
//! folder, the fingerprint of the commands the person confirmed. Any change to the commands
//! asks again. The file lies outside the collection on purpose: a downloaded folder cannot
//! confirm its own commands.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::commands::fingerprint;
use crate::config::Parse;
use crate::error::{Error, Result};
use crate::prompt::{Answer, Prompt};

/// The record of confirmations, as it is written in the file.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    /// Canonical folder path to the fingerprint of the commands confirmed for it.
    #[serde(default)]
    folders: BTreeMap<String, String>,
    /// Canonical folder path to every fingerprint confirmed for it. A matrix confirms several
    /// command sets at once, so one folder can hold more than one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    confirmed: BTreeMap<String, Vec<String>>,
}

/// The file that holds the confirmations, under the person's home folder.
#[must_use]
pub fn path() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".basamento").join("consent.toml"))
}

fn folder_key(root: &Path) -> String {
    root.canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn load() -> Record {
    path()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(record: &Record) -> Result<()> {
    let Some(file) = path() else {
        return Err(Error::Internal(
            "the home folder is not known, so the commands cannot be confirmed".to_owned(),
        ));
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|source| Error::Io {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    let text = toml::to_string(record).map_err(|err| Error::Internal(err.to_string()))?;
    std::fs::write(&file, text).map_err(|source| Error::Io { path: file, source })
}

/// Whether the commands of `parse` are the ones confirmed for `root`. A collection with no
/// commands needs no confirmation.
#[must_use]
pub fn is_confirmed(root: &Path, parse: &Parse) -> bool {
    let fingerprint = fingerprint(parse);
    let record = load();
    let folder = folder_key(root);
    record.folders.get(&folder) == Some(&fingerprint)
        || record
            .confirmed
            .get(&folder)
            .is_some_and(|list| list.contains(&fingerprint))
}

/// Records that the commands of `parse` are confirmed for `root`.
pub fn confirm(root: &Path, parse: &Parse) -> Result<()> {
    let mut record = load();
    let list = record.confirmed.entry(folder_key(root)).or_default();
    let fingerprint = fingerprint(parse);
    if !list.contains(&fingerprint) {
        list.push(fingerprint);
    }
    save(&record)
}

/// What `sync` does before it runs the commands of a collection that are not confirmed yet:
/// `assume_yes` (the `--yes` flag) confirms them; otherwise `approve` is asked, and the
/// commands are shown in its question.
///
/// # Errors
/// Fails when the person does not confirm, or when there is no one to ask.
pub fn confirm_for_sync(
    root: &Path,
    parse: &Parse,
    assume_yes: bool,
    approve: &mut dyn FnMut(&Prompt) -> Answer,
) -> Result<()> {
    confirm_all(root, &[parse], assume_yes, approve)
}

/// Like [`confirm_for_sync`], for several `[parse]` settings at once (a matrix runs each one):
/// the commands not yet confirmed are shown in one question, and each one is recorded when the
/// person answers yes.
///
/// # Errors
/// Fails when the person does not confirm, or when there is no one to ask.
pub fn confirm_all(
    root: &Path,
    parses: &[&Parse],
    assume_yes: bool,
    approve: &mut dyn FnMut(&Prompt) -> Answer,
) -> Result<()> {
    let pending: Vec<&Parse> = parses
        .iter()
        .copied()
        .filter(|parse| parse.runs_commands() && !is_confirmed(root, parse))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    if !assume_yes {
        ask(&pending, approve)?;
    }
    for parse in pending {
        confirm(root, parse)?;
    }
    Ok(())
}

fn ask(parses: &[&Parse], approve: &mut dyn FnMut(&Prompt) -> Answer) -> Result<()> {
    let mut question = String::from("This collection runs these commands to read files:\n");
    let mut shown = HashSet::new();
    for parse in parses {
        if !shown.insert(fingerprint(parse)) {
            continue;
        }
        for (ext, argv) in &parse.commands {
            question.push_str(&format!("  .{ext}: {}\n", argv.join(" ")));
        }
        if !parse.ocr.is_empty() {
            question.push_str(&format!("  OCR (PDF pages): {}\n", parse.ocr.join(" ")));
        }
        if let Some((name, argv)) = parse.custom_reader() {
            question.push_str(&format!("  PDF reader {name}: {}\n", argv.join(" ")));
        }
    }
    question.push_str("Run them?");
    match approve(&Prompt::yes_or_no(&question)) {
        Answer::Yes => Ok(()),
        Answer::No => Err(Error::Internal(
            "the commands were not confirmed; nothing was run".to_owned(),
        )),
        Answer::NoTerminal => Err(Error::Internal(
            "the commands in basamento.toml are not confirmed, and there is no terminal to confirm them; run sync in a terminal or pass --yes. Nothing was run".to_owned(),
        )),
    }
}
