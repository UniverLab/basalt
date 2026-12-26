//! `watch --install` and `--uninstall`: a service of the user that runs `basamento watch` at
//! logon. The service files are built by pure functions (in each platform module) and tested
//! by their content; no test installs a service. Nothing here runs unless the user asks.

mod launchd;
mod systemd;
mod windows;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Error, Result};
use crate::lock::WatchLock;

/// Text every file Basamento writes carries, so an uninstall never removes a file it did not write.
pub const MARKER: &str = "Written by basamento";

/// Installs the service for the binary at `exe` and starts it. Returns the line to print.
pub fn install(exe: &Path) -> Result<String> {
    let home = home()?;
    if cfg!(target_os = "linux") {
        systemd::install(exe, &home)
    } else if cfg!(target_os = "macos") {
        launchd::install(exe, &home)
    } else {
        windows::install(exe)
    }
}

/// Stops the service and removes it. Returns the line to print.
pub fn uninstall() -> Result<String> {
    let home = home()?;
    if cfg!(target_os = "linux") {
        systemd::uninstall(&home)
    } else if cfg!(target_os = "macos") {
        launchd::uninstall(&home)
    } else {
        windows::uninstall()
    }
}

/// Whether the service is installed, for `status`.
#[must_use]
pub fn installed() -> bool {
    let Ok(home) = home() else {
        return false;
    };
    if cfg!(target_os = "linux") {
        systemd::unit_path(&home).exists()
    } else if cfg!(target_os = "macos") {
        launchd::plist_path(&home).exists()
    } else {
        windows::task_exists()
    }
}

/// One line for `status`: whether a watcher covers the collection at `root`, and whether the
/// service is installed and active.
#[must_use]
pub fn watch_status(root: &Path) -> String {
    let watcher = match WatchLock::held(root) {
        Ok(true) => "running",
        Ok(false) => "not running",
        Err(_) => "unknown",
    };
    let service = if !installed() {
        "not installed"
    } else if active() {
        "installed, active"
    } else {
        "installed, not active"
    };
    format!("watcher: {watcher}; service: {service}")
}

/// Whether the installed service is running now.
fn active() -> bool {
    if cfg!(target_os = "linux") {
        run(
            "systemctl",
            &["--user", "is-active", "--quiet", systemd::UNIT],
        )
        .is_ok()
    } else if cfg!(target_os = "macos") {
        run("launchctl", &["list", launchd::LABEL]).is_ok()
    } else {
        windows::running()
    }
}

fn home() -> Result<PathBuf> {
    dirs::home_dir().ok_or_else(|| Error::Internal("the home folder is not known".to_owned()))
}

/// Writes `content` to `path`, unless a file is there that Basamento did not write.
pub(crate) fn write_owned(path: &Path, content: &str) -> Result<()> {
    if let Ok(existing) = fs::read_to_string(path) {
        if !existing.contains(MARKER) {
            return Err(not_ours(path));
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| io_error(path, &err))?;
    }
    fs::write(path, content).map_err(|err| io_error(path, &err))
}

/// Removes `path` if Basamento wrote it. Returns whether a file was removed.
pub(crate) fn remove_owned(path: &Path) -> Result<bool> {
    match fs::read_to_string(path) {
        Ok(existing) if existing.contains(MARKER) => {
            fs::remove_file(path).map_err(|err| io_error(path, &err))?;
            Ok(true)
        }
        Ok(_) => Err(not_ours(path)),
        Err(_) => Ok(false),
    }
}

/// Runs a system command; fails with its error output when it does not succeed.
pub(crate) fn run<S: AsRef<str>>(program: &str, args: &[S]) -> Result<()> {
    let words: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    let output = Command::new(program)
        .args(&words)
        .output()
        .map_err(|err| Error::Internal(format!("{program} did not run: {err}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Error::Internal(format!(
            "{program} {} failed: {}",
            words.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn not_ours(path: &Path) -> Error {
    Error::Internal(format!(
        "{} exists and was not written by basamento; it is not replaced",
        path.display()
    ))
}

fn io_error(path: &Path, err: &std::io::Error) -> Error {
    Error::Internal(format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_basamento_did_not_write_is_never_replaced() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("basamento-watch.service");
        fs::write(&path, "someone else's unit").expect("write");
        assert!(write_owned(&path, "ours").is_err());
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "someone else's unit"
        );
        assert!(remove_owned(&path).is_err());
        assert!(path.exists());
    }

    #[test]
    fn a_file_basamento_wrote_is_replaced_and_removed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested").join("basamento-watch.service");
        write_owned(&path, &format!("# {MARKER}\nfirst")).expect("first write");
        write_owned(&path, &format!("# {MARKER}\nsecond")).expect("second write");
        assert!(fs::read_to_string(&path).expect("read").contains("second"));
        assert!(remove_owned(&path).expect("remove"));
        assert!(!path.exists());
        assert!(!remove_owned(&path).expect("missing is fine"));
    }

    #[test]
    fn a_failed_command_reports_its_error_output() {
        let err = run::<&str>("false", &[]).expect_err("false exits with failure");
        assert!(err.to_string().contains("false"), "{err}");
    }
}
