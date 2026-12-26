//! The launchd agent on macOS: `~/Library/LaunchAgents/org.univerlab.basamento-watch.plist`.

use std::path::{Path, PathBuf};

use super::{remove_owned, run, write_owned, MARKER};
use crate::error::Result;

/// The agent's label, also the file's name without `.plist`.
pub const LABEL: &str = "org.univerlab.basamento-watch";

/// Where the property list is written for the user whose home is `home`.
#[must_use]
pub fn plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// The property list for the binary at `exe`: it runs `watch`, at load and again if it stops.
#[must_use]
pub fn plist_content(exe: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- {MARKER}. Remove it with: basamento watch --uninstall -->\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t\t<string>watch</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n",
        escape(&exe.to_string_lossy())
    )
}

/// Writes the agent, loads it and starts it.
pub fn install(exe: &Path, home: &Path) -> Result<String> {
    let path = plist_path(home);
    write_owned(&path, &plist_content(exe))?;
    let file = path.to_string_lossy().into_owned();
    // Unloading an agent that is not loaded is not an error; loading it again replaces it.
    let _ = run("launchctl", &["unload", "-w", file.as_str()]);
    run("launchctl", &["load", "-w", file.as_str()])?;
    Ok(format!("installed and started {file} (launchd agent)"))
}

/// Unloads the agent and removes its property list.
pub fn uninstall(home: &Path) -> Result<String> {
    let path = plist_path(home);
    let file = path.to_string_lossy().into_owned();
    let _ = run("launchctl", &["unload", "-w", file.as_str()]);
    let removed = remove_owned(&path)?;
    Ok(if removed {
        format!("stopped and removed {file}")
    } else {
        "not installed".to_owned()
    })
}

/// Escapes the characters XML reads as markup.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_runs_watch_at_load_and_is_marked() {
        let text = plist_content(Path::new("/Applications/basamento"));
        assert!(text.contains(MARKER), "{text}");
        assert!(
            text.contains("<string>org.univerlab.basamento-watch</string>"),
            "{text}"
        );
        assert!(
            text.contains("<string>/Applications/basamento</string>"),
            "{text}"
        );
        assert!(text.contains("<string>watch</string>"), "{text}");
        assert!(text.contains("<key>RunAtLoad</key>"), "{text}");
    }

    #[test]
    fn the_plist_path_is_in_the_user_launch_agents_folder() {
        assert_eq!(
            plist_path(Path::new("/Users/ana")),
            PathBuf::from("/Users/ana/Library/LaunchAgents/org.univerlab.basamento-watch.plist")
        );
    }

    #[test]
    fn markup_characters_in_the_path_are_escaped() {
        let text = plist_content(Path::new("/tmp/a & <b>/basamento"));
        assert!(
            text.contains("<string>/tmp/a &amp; &lt;b&gt;/basamento</string>"),
            "{text}"
        );
    }
}
