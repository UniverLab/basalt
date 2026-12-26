//! The PDF reader in a child process. `basamento internal-pdf-extract <file>` prints the
//! [`PdfText`] result as JSON; [`extract_isolated`] runs that under a time limit, so a file
//! that crashes or hangs the parser is reported and the rest of the sync goes on.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::OnceLock;
use std::time::Duration;

use super::{pages_of, pages_of_lopdf, PdfText};
use crate::isolate::{run_limited, Stop};

/// How long one PDF may take before it is abandoned.
pub const PDF_TIMEOUT: Duration = Duration::from_secs(30);

/// Name of the hidden subcommand that reads one PDF in a child process.
pub const CHILD_COMMAND: &str = "internal-pdf-extract";
/// Flag of the hidden subcommand that makes it read with `lopdf` alone.
pub const LOPDF_FLAG: &str = "--lopdf";

/// How a PDF is read: the program, the arguments before the file path, and the time limit.
#[derive(Debug, Clone)]
pub struct PdfRunner {
    /// Program that runs the PDF reader.
    pub program: PathBuf,
    /// Arguments for the program.
    pub args: Vec<String>,
    /// Longest a file may take before it is stopped.
    pub timeout: Duration,
}

impl PdfRunner {
    /// Reads one PDF through the runner. The error is the reason the file was not read.
    pub fn extract(&self, path: &Path) -> Result<PdfText, String> {
        extract_isolated(&self.program, &self.args, path, self.timeout, false)
    }

    /// Like [`PdfRunner::extract`], with `lopdf` alone (the `lopdf` reader setting).
    pub fn extract_lopdf(&self, path: &Path) -> Result<PdfText, String> {
        extract_isolated(&self.program, &self.args, path, self.timeout, true)
    }
}

/// The reader that [`set_pdf_reader`] installed for this process.
static READER: OnceLock<PdfRunner> = OnceLock::new();

/// Sets the program that reads PDFs for this process. The binary sets it once, first thing;
/// a later call is ignored. The engine never looks for a program itself.
pub fn set_pdf_reader(runner: PdfRunner) {
    // The first reader wins: a second call changes nothing.
    let _ = READER.set(runner);
}

/// The reader set by [`set_pdf_reader`]. Without one, the runner has no program, so each PDF
/// is reported as not read and the rest of the sync goes on.
#[must_use]
pub fn reader() -> PdfRunner {
    READER.get().cloned().unwrap_or(PdfRunner {
        program: PathBuf::new(),
        args: Vec::new(),
        timeout: PDF_TIMEOUT,
    })
}

/// Reads a PDF and writes its [`PdfText`] result to stdout as JSON. `lopdf` reads it with
/// `lopdf` alone. The error is a reason to print on stderr.
pub fn run_child(path: &Path, lopdf: bool) -> Result<(), String> {
    let result = std::fs::read(path)
        .map_err(|err| format!("unreadable: {err}"))
        .and_then(|bytes| {
            if lopdf {
                pages_of_lopdf(&bytes)
            } else {
                pages_of(&bytes)
            }
        });
    let json = serde_json::to_string(&result).map_err(|err| err.to_string())?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(json.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|err| format!("could not write the result: {err}"))
}

/// Runs `program args... [--lopdf] path` and reads its JSON result. Errors are reasons: `timed
/// out` when the child is still running at the limit (it is killed), `crashed: ...` when it
/// exits with a failure, and `unreadable` when it prints no result.
pub fn extract_isolated(
    program: &Path,
    args: &[String],
    path: &Path,
    timeout: Duration,
    lopdf: bool,
) -> Result<PdfText, String> {
    let mut argv: Vec<OsString> = args.iter().map(OsString::from).collect();
    if lopdf {
        argv.push(OsString::from(LOPDF_FLAG));
    }
    argv.push(path.as_os_str().to_owned());
    // The PDF reader's output is not capped: its result is the whole text of the file.
    let finished = run_limited(program.as_os_str(), &argv, None, timeout, u64::MAX).map_err(
        |stop| match stop {
            Stop::TimedOut => "timed out".to_owned(),
            other => format!("could not start the PDF reader: {other}"),
        },
    )?;
    if !finished.status.success() {
        return Err(crash_reason(&finished.status, &finished.stderr));
    }
    let result: Result<PdfText, String> = serde_json::from_slice(&finished.stdout)
        .map_err(|_| "unreadable: the PDF reader gave no result".to_owned())?;
    result
}

fn crash_reason(status: &ExitStatus, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    match text.lines().map(str::trim).find(|line| !line.is_empty()) {
        Some(line) => format!("crashed: {line}"),
        None => format!("crashed: {status}"),
    }
}
