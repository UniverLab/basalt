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

use crate::config::{readers, Parse};
use crate::isolate::{run_limited, Stop};

/// Most output a command may write to standard output: 32 MiB.
pub const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;

/// Reason for a file whose commands are not confirmed yet.
pub const PENDING: &str = "pending: commands not confirmed";

/// The reader of PDF files as the parser uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfReader {
    /// `pdf-extract`, with `lopdf` as the fallback. The default.
    Default,
    /// `lopdf` alone.
    Lopdf,
    /// A name in `[parse.readers]` and its command: the text comes from the command's output.
    Custom(String, Vec<String>),
}

/// The commands of a collection as the parser uses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commands {
    /// Extension, in lowercase without the dot, to its command.
    pub map: BTreeMap<String, Vec<String>>,
    /// Command for PDF pages with no text layer; empty means none.
    pub ocr: Vec<String>,
    /// Limit of each run.
    pub timeout: Duration,
    /// Reader of PDF files.
    pub pdf: PdfReader,
    /// Whether the person has confirmed these commands. Nothing runs until it is true.
    pub allowed: bool,
}

impl Default for Commands {
    fn default() -> Self {
        Self {
            map: BTreeMap::new(),
            ocr: Vec::new(),
            timeout: Duration::from_secs(crate::config::DEFAULT_TIMEOUT_SECONDS),
            pdf: PdfReader::Default,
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
            pdf: reader_of(parse),
            allowed,
        }
    }

    /// Whether any command is configured at all, a custom PDF reader included.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        !self.map.is_empty() || !self.ocr.is_empty() || self.custom_reader().is_some()
    }

    /// The name and command of the custom PDF reader, if one is chosen.
    fn custom_reader(&self) -> Option<(&str, &[String])> {
        match &self.pdf {
            PdfReader::Custom(name, argv) => Some((name.as_str(), argv.as_slice())),
            _ => None,
        }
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

    /// Runs one command on `input`, with `{page}` set when `page` is given, and returns its
    /// standard output as it is. The error is the reason the file is left out.
    pub fn run_raw(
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
        String::from_utf8(finished.stdout).map_err(|_| "not UTF-8".to_owned())
    }

    /// Like [`Commands::run_raw`], with the text trimmed; no text is the reason `empty`.
    pub fn run(
        &self,
        argv: &[String],
        input: &Path,
        page: Option<usize>,
    ) -> Result<String, String> {
        let text = self.run_raw(argv, input, page)?;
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
    /// that reads it; for a PDF, the OCR command and the reader. Empty when none is set, so the
    /// default settings keep the keys they had before readers could be chosen.
    #[must_use]
    pub fn settings_for(&self, rel: &str, is_pdf: bool) -> String {
        if let Some(argv) = self.argv_for(rel) {
            return sha(&argv.join("\u{0}"));
        }
        if !is_pdf {
            return String::new();
        }
        let ocr = if self.ocr.is_empty() {
            String::new()
        } else {
            sha(&self.ocr.join("\u{0}"))
        };
        match (ocr.is_empty(), self.reader_part().is_empty()) {
            (true, true) => String::new(),
            (false, true) => ocr,
            (true, false) => self.reader_part(),
            (false, false) => sha(&format!("{ocr}\u{0}{}", self.reader_part())),
        }
    }

    /// The part of the cache key that names the PDF reader: empty for the default. It starts
    /// with a NUL, which no OCR command's joined arguments can start with (the program is never
    /// empty), so a reader never shares a key with an OCR command.
    fn reader_part(&self) -> String {
        match &self.pdf {
            PdfReader::Default => String::new(),
            PdfReader::Lopdf => sha(&format!("\u{0}{}", readers::LOPDF)),
            PdfReader::Custom(name, argv) => {
                sha(&format!("\u{0}{name}\u{0}{}", argv.join("\u{0}")))
            }
        }
    }

    /// What `sync` keeps in the index to know which commands the files were read with: the
    /// fingerprint of the commands, and `+pending` while they are not confirmed. Empty when no
    /// command is configured.
    #[must_use]
    pub fn state_text(&self) -> String {
        if !self.is_configured() {
            return String::new();
        }
        let fingerprint = fingerprint_of(&self.map, &self.ocr, self.custom_reader());
        if self.allowed {
            fingerprint
        } else {
            format!("{fingerprint}+pending")
        }
    }
}

/// The reader of PDF files that `parse` chooses.
fn reader_of(parse: &Parse) -> PdfReader {
    match parse.pdf.as_deref() {
        None | Some(readers::DEFAULT) => PdfReader::Default,
        Some(readers::LOPDF) => PdfReader::Lopdf,
        Some(_) => match parse.custom_reader() {
            Some((name, argv)) => PdfReader::Custom(name.to_owned(), argv.to_vec()),
            None => PdfReader::Default,
        },
    }
}

/// Fingerprint of `[parse]`'s commands and OCR command: the SHA-256 of their canonical JSON.
/// A custom PDF reader adds its own key; without one the JSON is what it was before readers.
#[must_use]
pub fn fingerprint(parse: &Parse) -> String {
    fingerprint_of(&parse.commands, &parse.ocr, parse.custom_reader())
}

fn fingerprint_of(
    commands: &BTreeMap<String, Vec<String>>,
    ocr: &[String],
    reader: Option<(&str, &[String])>,
) -> String {
    let mut json = serde_json::json!({ "commands": commands, "ocr": ocr });
    if let (Some((name, argv)), Some(map)) = (reader, json.as_object_mut()) {
        map.insert(
            "pdf".to_owned(),
            serde_json::json!({ "name": name, "command": argv }),
        );
    }
    sha(&json.to_string())
}

/// The SHA-256 of `text`, in hex.
fn sha(text: &str) -> String {
    crate::index::sha256_hex(text.as_bytes())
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

#[cfg(test)]
mod reader_tests {
    use super::*;

    /// The cache key and the fingerprint of the default reader, as they were before readers
    /// could be chosen: an existing collection keeps its cached text and its confirmation.
    #[test]
    fn the_default_reader_keeps_the_keys_it_had() {
        let mut commands = Commands::default();
        assert_eq!(commands.settings_for("a.pdf", true), "");
        commands.ocr = vec!["ocr-page".to_owned(), "{input}".to_owned()];
        let before = sha(&commands.ocr.join("\u{0}"));
        assert_eq!(commands.settings_for("a.pdf", true), before);
        assert_eq!(commands.settings_for("a.txt", false), "");

        let parse = Parse {
            ocr: commands.ocr.clone(),
            ..Parse::default()
        };
        let json = serde_json::json!({ "commands": BTreeMap::<String, Vec<String>>::new(), "ocr": parse.ocr });
        assert_eq!(fingerprint(&parse), sha(&json.to_string()));
        let named = Parse {
            pdf: Some("pdf-extract".to_owned()),
            ..parse.clone()
        };
        assert_eq!(fingerprint(&named), fingerprint(&parse));
        assert_eq!(reader_of(&named), PdfReader::Default);
    }

    #[test]
    fn lopdf_and_a_custom_reader_each_change_the_key() {
        let parse = Parse {
            pdf: Some("lopdf".to_owned()),
            ..Parse::default()
        };
        let lopdf = Commands::from_parse(&parse, true);
        assert_eq!(lopdf.pdf, PdfReader::Lopdf);
        assert_ne!(lopdf.settings_for("a.pdf", true), "");
        assert_eq!(lopdf.settings_for("a.txt", false), "");
        // An OCR command named `lopdf` must not share the reader's cache key.
        let ocr_named = Parse {
            ocr: vec!["lopdf".to_owned()],
            ..Parse::default()
        };
        assert_ne!(
            Commands::from_parse(&ocr_named, true).settings_for("a.pdf", true),
            lopdf.settings_for("a.pdf", true)
        );

        let readers = BTreeMap::from([("poppler".to_owned(), vec!["tool".to_owned()])]);
        let custom = Parse {
            pdf: Some("poppler".to_owned()),
            readers,
            ..Parse::default()
        };
        let reader = Commands::from_parse(&custom, true);
        assert!(reader.is_configured());
        assert_ne!(
            reader.settings_for("a.pdf", true),
            lopdf.settings_for("a.pdf", true)
        );
        assert_ne!(fingerprint(&custom), fingerprint(&Parse::default()));
    }
}
