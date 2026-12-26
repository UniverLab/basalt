//! What a sync reports, in words for a person. Shared by the command line and the MCP
//! server, so both say the same thing.

use crate::sync::SyncReport;

/// One line: what changed, what was embedded, what the index holds, and what was skipped.
pub fn sync_summary(report: &SyncReport) -> String {
    let mut line = if report.changed == 0 && report.removed == 0 {
        format!(
            "No file changed since the last sync, so nothing was embedded. The index holds {} in .basamento/index.db.",
            plural(report.passages, "passage")
        )
    } else {
        format!(
            "{} changed, {} removed; embedded {}. The index holds {} from {} in .basamento/index.db.",
            plural(report.changed, "file"),
            report.removed,
            plural(report.embedded, "passage"),
            plural(report.passages, "passage"),
            plural(report.files_read, "file")
        )
    };
    if report.damaged > 0 {
        line.push_str(&format!(
            " {} found damaged in the cache and computed again.",
            plural(report.damaged, "entry")
        ));
    }
    if !report.skipped.is_empty() {
        let list = report
            .skipped
            .iter()
            .map(|(file, reason)| format!("{file} ({reason})"))
            .collect::<Vec<_>>()
            .join("; ");
        line.push_str(&format!(
            " Skipped {}: {list}.",
            plural(report.skipped.len(), "file")
        ));
    }
    line
}

/// Pluralises a word for a count.
pub fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_and_lists_skipped_files_on_one_line() {
        let report = SyncReport {
            files_read: 2,
            passages: 3,
            embedded: 3,
            changed: 2,
            added: 0,
            removed: 0,
            skipped: vec![
                ("pic.png".to_owned(), "unsupported type".to_owned()),
                ("empty.txt".to_owned(), "empty".to_owned()),
            ],
            rebuilt: false,
            damaged: 0,
        };
        let line = sync_summary(&report);
        assert_eq!(line.lines().count(), 1, "summary: {line}");
        assert!(
            line.contains("2 files changed, 0 removed; embedded 3 passages."),
            "{line}"
        );
        assert!(
            line.contains("The index holds 3 passages from 2 files"),
            "{line}"
        );
        assert!(line.contains("pic.png (unsupported type)"), "{line}");
        assert!(line.contains("empty.txt (empty)"), "{line}");
    }

    #[test]
    fn summary_without_skips_is_one_short_line() {
        let report = SyncReport {
            files_read: 1,
            passages: 1,
            changed: 1,
            added: 0,
            embedded: 1,
            skipped: Vec::new(),
            ..SyncReport::default()
        };
        assert_eq!(
            sync_summary(&report),
            "1 file changed, 0 removed; embedded 1 passage. The index holds 1 passage from 1 file in .basamento/index.db."
        );
    }

    #[test]
    fn a_sync_with_no_changes_says_it_embedded_nothing() {
        let report = SyncReport {
            files_read: 4,
            passages: 12,
            ..SyncReport::default()
        };
        assert_eq!(
            sync_summary(&report),
            "No file changed since the last sync, so nothing was embedded. The index holds 12 passages in .basamento/index.db."
        );
    }

    #[test]
    fn plural_counts_with_and_without_an_s() {
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(0, "file"), "0 files");
        assert_eq!(plural(7, "passage"), "7 passages");
    }

    #[test]
    fn summary_lists_skips_with_a_plural_count() {
        let report = SyncReport {
            changed: 1,
            added: 0,
            skipped: vec![("a.md".to_owned(), "empty".to_owned())],
            ..SyncReport::default()
        };
        assert!(sync_summary(&report).ends_with("Skipped 1 file: a.md (empty)."));
    }
}
