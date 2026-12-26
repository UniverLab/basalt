//! The logon task on Windows: `BasamentoWatch`, created for the current user with limited rights.

use std::path::Path;
use std::process::Command;

use super::run;
use crate::error::{Error, Result};

/// The scheduled task's name.
pub const TASK: &str = "BasamentoWatch";

/// The arguments of `schtasks` that create the logon task for the binary at `exe`.
#[must_use]
pub fn create_args(exe: &Path) -> Vec<String> {
    [
        "/Create", "/SC", "ONLOGON", "/TN", TASK, "/RL", "LIMITED", "/TR",
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .chain(std::iter::once(format!("\"{}\" watch", exe.display())))
    .collect()
}

/// Whether the task exists.
#[must_use]
pub fn task_exists() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Whether the task is running now, from its status in the task list.
#[must_use]
pub fn running() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK, "/FO", "LIST"])
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                    line.trim_start().starts_with("Status:") && line.contains("Running")
                })
        })
}

/// Creates the logon task and starts it now. An existing task is not replaced.
pub fn install(exe: &Path) -> Result<String> {
    if task_exists() {
        return Err(Error::Internal(format!(
            "the task {TASK} already exists; run `basamento watch --uninstall` first"
        )));
    }
    run("schtasks", &create_args(exe))?;
    run("schtasks", &["/Run", "/TN", TASK])?;
    Ok(format!("installed and started the logon task {TASK}"))
}

/// Ends the task and deletes it.
pub fn uninstall() -> Result<String> {
    if !task_exists() {
        return Ok("not installed".to_owned());
    }
    // Ending a task that is not running is not an error here.
    let _ = run("schtasks", &["/End", "/TN", TASK]);
    run("schtasks", &["/Delete", "/TN", TASK, "/F"])?;
    Ok(format!("stopped and removed the logon task {TASK}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_task_runs_watch_for_the_current_user_with_limited_rights() {
        let args = create_args(&PathBuf::from("C:\\Tools\\basamento.exe"));
        let joined = args.join(" ");
        assert!(joined.contains("/SC ONLOGON"), "{joined}");
        assert!(joined.contains("/TN BasamentoWatch"), "{joined}");
        assert!(joined.contains("/RL LIMITED"), "{joined}");
        assert!(
            joined.ends_with("/TR \"C:\\Tools\\basamento.exe\" watch"),
            "{joined}"
        );
        assert!(!joined.contains("HIGHEST"), "{joined}");
    }
}
