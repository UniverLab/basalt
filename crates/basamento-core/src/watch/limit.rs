//! The system's limit of watched folders. Only Linux has a limit that can be read here
//! (`fs.inotify.max_user_watches`); Basamento never changes it, it only says what to run.

use std::fs;

/// Where Linux keeps the limit of watches per user.
pub const LIMIT_FILE: &str = "/proc/sys/fs/inotify/max_user_watches";

/// The value the message suggests.
pub const SUGGESTED: u64 = 524_288;

/// The limit now in force, or `None` where it cannot be read (every system but Linux).
#[must_use]
pub fn current() -> Option<u64> {
    fs::read_to_string(LIMIT_FILE)
        .ok()
        .and_then(|text| text.trim().parse().ok())
}

/// The message for a collection that cannot be watched because the limit is `current`.
#[must_use]
pub fn limit_message(current: u64) -> String {
    format!(
        "the system watches at most {current} folders (fs.inotify.max_user_watches); \
         this collection is checked every 60 seconds instead. To watch it at once, run: \
         sudo sysctl fs.inotify.max_user_watches={SUGGESTED}"
    )
}

/// The message for a collection that cannot be watched for a reason other than the limit.
#[must_use]
pub fn fallback_message(reason: &str) -> String {
    format!("cannot watch this collection ({reason}); it is checked every 60 seconds instead")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_message_names_the_setting_the_value_and_the_command() {
        let text = limit_message(8192);
        assert!(text.contains("fs.inotify.max_user_watches"), "{text}");
        assert!(text.contains("8192"), "{text}");
        assert!(
            text.contains("sudo sysctl fs.inotify.max_user_watches=524288"),
            "{text}"
        );
        assert!(text.contains("60 seconds"), "{text}");
    }

    #[test]
    fn the_fallback_message_carries_the_system_reason() {
        let text = fallback_message("too many open files");
        assert!(text.contains("too many open files"), "{text}");
        assert!(text.contains("60 seconds"), "{text}");
    }
}
