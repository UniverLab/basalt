//! Runs one program under a time limit and an output limit, and ends it together with its
//! children. The PDF reader and the commands of `[parse]` both run this way, so a program that
//! hangs, floods its output or leaves helpers behind cannot stop a sync.
//!
//! On Unix the program gets its own process group and the group is killed; on Windows
//! `taskkill /T` ends the tree. No dependency and no `unsafe`: the kill goes through the
//! system's own `kill` or `taskkill`.

use std::ffi::OsStr;
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often the caller checks whether the program has finished.
const POLL: Duration = Duration::from_millis(20);

/// Most stderr kept from a run; it is only used to say why a run failed.
const STDERR_LIMIT: u64 = 64 * 1024;

/// What a run that finished gave back.
#[derive(Debug)]
pub struct Finished {
    /// How the child process exited.
    pub status: ExitStatus,
    /// Bytes the child wrote to standard output.
    pub stdout: Vec<u8>,
    /// Bytes the child wrote to standard error.
    pub stderr: Vec<u8>,
}

/// Why a run did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The program is not installed (or not on the search path).
    Missing,
    /// The program could not be started for another reason.
    NotStarted(String),
    /// The program was still running at the limit; it was ended.
    TimedOut,
    /// The output went over the limit; the program was ended.
    TooLarge,
    /// The program could not be waited for.
    Broken(String),
}

/// Runs `program` with `args` in `cwd` (the current folder when `None`). The run ends at
/// `timeout`, or when stdout passes `cap` bytes; either way the program and its children are
/// ended. Stdin is empty.
pub fn run_limited(
    program: &OsStr,
    args: &[OsString],
    cwd: Option<&Path>,
    timeout: Duration,
    cap: u64,
) -> Result<Finished, Stop> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    own_group(&mut command);
    let mut child = command.spawn().map_err(|err| match err.kind() {
        ErrorKind::NotFound => Stop::Missing,
        _ => Stop::NotStarted(err.to_string()),
    })?;
    let pid = child.id();
    let stdout = read_capped(child.stdout.take(), cap, pid);
    let stderr = keep_head(child.stderr.take(), STDERR_LIMIT);
    let waited = wait_for(&mut child, timeout);
    end_tree(pid);
    let (stdout, too_large) = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let status = waited?;
    if too_large {
        return Err(Stop::TooLarge);
    }
    Ok(Finished {
        status,
        stdout,
        stderr,
    })
}

/// Reads a pipe up to `cap` bytes on its own thread, so a full pipe never blocks the program.
/// Past the cap the whole tree is ended at once, and the flag says so.
fn read_capped(
    pipe: Option<impl Read + Send + 'static>,
    cap: u64,
    pid: u32,
) -> JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let Some(pipe) = pipe else {
            return (buffer, false);
        };
        let _ = pipe.take(cap.saturating_add(1)).read_to_end(&mut buffer);
        let too_large = u64::try_from(buffer.len()).unwrap_or(u64::MAX) > cap;
        if too_large {
            end_tree(pid);
        }
        (buffer, too_large)
    })
}

/// Reads a pipe to its end on its own thread, keeping only the first `keep` bytes. The rest is
/// read and dropped, so a program that writes a lot to stderr (progress bars, say) is not
/// blocked on a full pipe and is not ended for it.
fn keep_head(pipe: Option<impl Read + Send + 'static>, keep: u64) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let Some(mut pipe) = pipe else {
            return kept;
        };
        let mut chunk = [0u8; 8192];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let kept_so_far = u64::try_from(kept.len()).unwrap_or(u64::MAX);
            let room = usize::try_from(keep.saturating_sub(kept_so_far)).unwrap_or(usize::MAX);
            let keep_now = n.min(room);
            kept.extend_from_slice(chunk.get(..keep_now).unwrap_or_default());
        }
        kept
    })
}

/// Waits for the program to exit. At the limit the tree is ended and [`Stop::TimedOut`]
/// is returned.
fn wait_for(child: &mut Child, timeout: Duration) -> Result<ExitStatus, Stop> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                end_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(Stop::TimedOut);
            }
            Err(err) => return Err(Stop::Broken(err.to_string())),
        }
    }
}

#[cfg(unix)]
fn own_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn own_group(_command: &mut Command) {}

/// Ends every process of the program's group, so its children go too. Failure is ignored:
/// the group may already be gone.
#[cfg(unix)]
fn end_tree(pid: u32) {
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg("--")
        .arg(format!("-{pid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Ends the program and its children with `taskkill /T`. Failure is ignored.
#[cfg(not(unix))]
fn end_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID"])
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "not installed"),
            Self::NotStarted(text) => write!(f, "could not start: {text}"),
            Self::TimedOut => write!(f, "timed out"),
            Self::TooLarge => write!(f, "output too large"),
            Self::Broken(text) => write!(f, "could not wait: {text}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_is_reported_as_missing() {
        let got = run_limited(
            OsStr::new("basamento-no-such-program-xyz"),
            &[],
            None,
            Duration::from_secs(5),
            1024,
        );
        assert_eq!(got.err(), Some(Stop::Missing));
    }

    #[cfg(unix)]
    #[test]
    fn a_lot_of_stderr_neither_ends_the_program_nor_loses_its_output() {
        let args = [
            OsString::from("-c"),
            OsString::from("head -c 200000 /dev/zero >&2; echo ok"),
        ];
        let got = run_limited(OsStr::new("sh"), &args, None, Duration::from_secs(20), 1024)
            .expect("the program runs to its end");
        assert!(got.status.success(), "{:?}", got.status);
        assert_eq!(got.stdout, b"ok\n");
        assert_eq!(u64::try_from(got.stderr.len()).ok(), Some(STDERR_LIMIT));
    }
}
