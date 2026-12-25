//! The PDF reader in a child process. `basalt-rag internal-pdf-extract <file>` prints the
//! [`PdfText`] result as JSON; [`extract_isolated`] runs that under a time limit, so a file
//! that crashes or hangs the parser is reported and the rest of the sync goes on.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use super::{pages_of, PdfText};
use crate::isolate::{run_limited, Stop};

/// How long one PDF may take before it is abandoned.
pub const PDF_TIMEOUT: Duration = Duration::from_secs(30);

/// Name of the hidden subcommand that reads one PDF in a child process.
pub const CHILD_COMMAND: &str = "internal-pdf-extract";

/// How a PDF is read: the program, the arguments before the file path, and the time limit.
#[derive(Debug, Clone)]
pub struct PdfRunner {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
}

impl PdfRunner {
    /// The runner that reads PDFs with this very program.
    pub fn this_binary() -> std::io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: vec![CHILD_COMMAND.to_owned()],
            timeout: PDF_TIMEOUT,
        })
    }

    /// Reads one PDF through the runner. The error is the reason the file was not read.
    pub fn extract(&self, path: &Path) -> Result<PdfText, String> {
        extract_isolated(&self.program, &self.args, path, self.timeout)
    }
}

/// Reads a PDF and writes its [`PdfText`] result to stdout as JSON. The error is a reason
/// to print on stderr.
pub fn run_child(path: &Path) -> Result<(), String> {
    let result = std::fs::read(path)
        .map_err(|err| format!("unreadable: {err}"))
        .and_then(|bytes| pages_of(&bytes));
    let json = serde_json::to_string(&result).map_err(|err| err.to_string())?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(json.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|err| format!("could not write the result: {err}"))
}

/// Runs `program args... path` and reads its JSON result. Errors are reasons: `timed out`
/// when the child is still running at the limit (it is killed), `crashed: ...` when it
/// exits with a failure, and `unreadable` when it prints no result.
pub fn extract_isolated(
    program: &Path,
    args: &[String],
    path: &Path,
    timeout: Duration,
) -> Result<PdfText, String> {
    let mut argv: Vec<OsString> = args.iter().map(OsString::from).collect();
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
