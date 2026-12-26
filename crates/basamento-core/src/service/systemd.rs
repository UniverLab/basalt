//! The systemd user service on Linux: `~/.config/systemd/user/basamento-watch.service`.

use std::path::{Path, PathBuf};

use super::{remove_owned, run, write_owned, MARKER};
use crate::error::Result;

/// The unit's file name.
pub const UNIT: &str = "basamento-watch.service";

/// Where the unit file is written for the user whose home is `home`.
#[must_use]
pub fn unit_path(home: &Path) -> PathBuf {
    home.join(".config").join("systemd").join("user").join(UNIT)
}

/// The unit file for the binary at `exe`. It runs `watch` and restarts it after a failure.
#[must_use]
pub fn unit_content(exe: &Path) -> String {
    format!(
        "# {MARKER}. Remove it with: basamento watch --uninstall\n\
         [Unit]\n\
         Description=Basamento: keep collections up to date\n\
         \n\
         [Service]\n\
         ExecStart={} watch\n\
         Restart=on-failure\n\
         RestartSec=30\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        quote(exe)
    )
}

/// Writes the unit, loads it and starts it now and at each logon.
pub fn install(exe: &Path, home: &Path) -> Result<String> {
    let path = unit_path(home);
    write_owned(&path, &unit_content(exe))?;
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", "--now", UNIT])?;
    Ok(format!(
        "installed and started {} (systemd user service)",
        path.display()
    ))
}

/// Stops and disables the service, then removes its unit file.
pub fn uninstall(home: &Path) -> Result<String> {
    let path = unit_path(home);
    // Stopping a service that is not running is not an error here.
    let _ = run("systemctl", &["--user", "disable", "--now", UNIT]);
    let removed = remove_owned(&path)?;
    let _ = run("systemctl", &["--user", "daemon-reload"]);
    Ok(if removed {
        format!("stopped and removed {}", path.display())
    } else {
        "not installed".to_owned()
    })
}

/// The path as systemd reads it in `ExecStart`: quoted, with `%` and quotes escaped.
fn quote(exe: &Path) -> String {
    let text = exe
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_runs_watch_from_the_binary_path_and_is_marked() {
        let text = unit_content(Path::new("/opt/basamento/bin/basamento"));
        assert!(text.contains(MARKER), "{text}");
        assert!(
            text.contains("ExecStart=\"/opt/basamento/bin/basamento\" watch\n"),
            "{text}"
        );
        assert!(text.contains("WantedBy=default.target"), "{text}");
        assert!(text.contains("Restart=on-failure"), "{text}");
    }

    #[test]
    fn the_unit_path_is_in_the_user_systemd_folder() {
        let path = unit_path(Path::new("/home/ana"));
        assert_eq!(
            path,
            PathBuf::from("/home/ana/.config/systemd/user/basamento-watch.service")
        );
    }

    #[test]
    fn percent_and_quotes_in_the_path_are_escaped() {
        let text = unit_content(Path::new("/x/50%\"off\"/basamento"));
        assert!(
            text.contains("ExecStart=\"/x/50%%\\\"off\\\"/basamento\" watch"),
            "{text}"
        );
    }
}
