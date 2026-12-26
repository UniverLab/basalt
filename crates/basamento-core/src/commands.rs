//! The commands of `[parse]`: programs that turn a file Basamento does not read itself, or a PDF
//! page with no text, into text. A command runs without a shell, in a fresh temporary folder,
//! under the limits of [`crate::isolate`]. Its standard output is the text.
//!
//! Commands come only from the collection's `basamento.toml`, and run only once the person has
//! confirmed them (see [`crate::commands_consent`]); until then the files stay pending.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::Parse;
use crate::isolate::{run_limited, Stop};

/// Most output a command may write to standard output: 32 MiB.
pub const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;

/// Reason for a file whose commands are not confirmed yet.
pub const PENDING: &str = "pending: commands not confirmed";

/// The commands of a collection as the parser uses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commands {
    /// Extension, in lowercase without the dot, to its command.
    pub map: BTreeMap<String, Vec<String>>,
    /// Command for PDF pages with no text layer; empty means none.
    pub ocr: Vec<String>,
    /// Limit of each run.
    pub timeout: Duration,
    /// Whether the person has confirmed these commands. Nothing runs until it is true.
    pub allowed: bool,
}

impl Default for Commands {
    fn default() -> Self {
        Self {
            map: BTreeMap::new(),
            ocr: Vec::new(),
            timeout: Duration::from_secs(crate::config::DEFAULT_TIMEOUT_SECONDS),
            allowed: false,
        }
    }
}

impl Commands {
    /// The commands of `[parse]`, with the confirmation the consent record gave.
    #[must_use]
    pub fn from_parse(parse: &Parse, allowed: bool) -> Self {
        Self {
            map: parse.commands.clone(),
            ocr: parse.ocr.clone(),
            timeout: Duration::from_secs(parse.timeout_seconds),
            allowed,
        }
    }

    /// Whether any command is configured at all.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        !self.map.is_empty() || !self.ocr.is_empty()
    }

    /// The command for the extension of `rel`, if one is configured.
    #[must_use]
    pub fn argv_for(&self, rel: &str) -> Option<&[String]> {
        let ext = Path::new(rel).extension()?.to_str()?.to_ascii_lowercase();
        self.map.get(&ext).map(Vec::as_slice)
    }

    /// The extensions that have a command, so that the scan lists those files too.
    #[must_use]
    pub fn extensions(&self) -> Vec<String> {
        self.map.keys().cloned().collect()
    }

    /// Refuses to run anything until the commands are confirmed.
    pub fn check_allowed(&self) -> Result<(), String> {
        if self.allowed {
            Ok(())
        } else {
            Err(PENDING.to_owned())
        }
    }

    /// Runs one command on `input`, with `{page}` set when `page` is given. The error is the
    /// reason the file is left out.
    pub fn run(
        &self,
        argv: &[String],
        input: &Path,
        page: Option<usize>,
    ) -> Result<String, String> {
        let (program, rest) = argv
            .split_first()
            .ok_or_else(|| "failed: no program".to_owned())?;
        let folder = TempFolder::new()?;
        let args: Vec<OsString> = rest
            .iter()
            .map(|arg| substitute(arg, input, page))
            .collect();
        let finished = run_limited(
            OsStr::new(program),
            &args,
            Some(folder.path()),
            self.timeout,
            OUTPUT_LIMIT,
        )
        .map_err(|stop| reason(program, &stop))?;
        if !finished.status.success() {
            let code = finished
                .status
                .code()
                .map_or("by a signal".to_owned(), |code| format!("exit {code}"));
            return Err(format!("failed: {code}"));
        }
        let text = String::from_utf8(finished.stdout).map_err(|_| "not UTF-8".to_owned())?;
        let text = text.trim();
        if text.is_empty() {
            return Err("empty".to_owned());
        }
        Ok(text.to_owned())
    }

    /// Text of a PDF page with no text layer. `per_page` says whether `{page}` is in the
    /// command: when it is not, the whole file is one run.
    pub fn ocr_page(&self, input: &Path, page: usize) -> Result<String, String> {
        self.run(&self.ocr, input, Some(page))
    }

    /// The settings the parse cache key holds for `rel`: the argument list of the command
    /// that reads it. Empty when no command reads it.
    #[must_use]
    pub fn settings_for(&self, rel: &str, is_pdf: bool) -> String {
        if let Some(argv) = self.argv_for(rel) {
            return crate::index::sha256_hex(argv.join("\u{0}").as_bytes());
        }
        if is_pdf && !self.ocr.is_empty() {
            return crate::index::sha256_hex(self.ocr.join("\u{0}").as_bytes());
        }
        String::new()
    }

    /// What `sync` keeps in the index to know which commands the files were read with: the
    /// fingerprint of the commands, and `+pending` while they are not confirmed. Empty when no
    /// command is configured.
    #[must_use]
    pub fn state_text(&self) -> String {
        if !self.is_configured() {
            return String::new();
        }
        let fingerprint = fingerprint_of(&self.map, &self.ocr);
        if self.allowed {
            fingerprint
        } else {
            format!("{fingerprint}+pending")
        }
    }
}

/// Fingerprint of `[parse]`'s commands and OCR command: the SHA-256 of their canonical JSON.
#[must_use]
pub fn fingerprint(parse: &Parse) -> String {
    fingerprint_of(&parse.commands, &parse.ocr)
}

fn fingerprint_of(commands: &BTreeMap<String, Vec<String>>, ocr: &[String]) -> String {
    let json = serde_json::json!({ "commands": commands, "ocr": ocr });
    crate::index::sha256_hex(json.to_string().as_bytes())
}

/// Replaces `{input}` and `{page}` in one argument.
fn substitute(arg: &str, input: &Path, page: Option<usize>) -> OsString {
    let text = arg.replace("{input}", &input.to_string_lossy());
    let text = match page {
        Some(page) => text.replace("{page}", &page.to_string()),
        None => text,
    };
    OsString::from(text)
}

/// The reason a command did not finish, given to the person in `sync` and `status`.
fn reason(program: &str, stop: &Stop) -> String {
    match stop {
        Stop::Missing => format!("not installed: {program}"),
        other => format!("{other}"),
    }
}

/// A folder made for one command run and removed when the run ends.
struct TempFolder(PathBuf);

static NEXT: AtomicU64 = AtomicU64::new(0);

impl TempFolder {
    fn new() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = format!(
            "basamento-parse-{}-{}-{nanos}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).map_err(|err| format!("no temporary folder: {err}"))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_replaced_in_each_argument() {
        let got = substitute("--page={page}", Path::new("/a/b.pdf"), Some(3));
        assert_eq!(got, OsString::from("--page=3"));
        let got = substitute("{input}", Path::new("/a/b.pdf"), None);
        assert_eq!(got, OsString::from("/a/b.pdf"));
    }

    #[test]
    fn a_pending_state_differs_from_a_confirmed_one() {
        let mut commands = Commands::default();
        commands.map.insert("docx".to_owned(), vec!["x".to_owned()]);
        let pending = commands.state_text();
        assert!(pending.ends_with("+pending"), "{pending}");
        commands.allowed = true;
        assert_eq!(commands.state_text(), pending.trim_end_matches("+pending"));
        assert_eq!(Commands::default().state_text(), "");
    }
}
