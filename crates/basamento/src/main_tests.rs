//! Unit tests of the command line: the summaries and messages it prints.

use super::*;
use basamento_core::{Progress, SyncReport};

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
fn limit_must_be_a_whole_number_of_at_least_one() {
    assert_eq!(parse_limit("3"), Ok(3));
    assert!(parse_limit("0")
        .unwrap_err()
        .contains("0 is not a number of 1 or more"));
    assert!(parse_limit("many").is_err());
    assert!(parse_limit("-2").is_err());
}

#[test]
fn download_and_embedding_progress_are_printed_without_panics() {
    let mut printer = ProgressPrinter::default();
    printer.print(&Progress::Download {
        name: "model.onnx",
        url: "https://example.invalid/model.onnx",
        bytes: 470_268_510,
    });
    printer.print(&Progress::Embed {
        done: 0,
        total: 0,
        eta_secs: None,
    });
    printer.print(&Progress::Embed {
        done: 1,
        total: 40,
        eta_secs: Some(12),
    });
    // Done 2 and 3 of 40 share the step 1 (of 20): only the first of them prints.
    printer.print(&Progress::Embed {
        done: 2,
        total: 40,
        eta_secs: Some(11),
    });
    printer.print(&Progress::Embed {
        done: 3,
        total: 40,
        eta_secs: Some(11),
    });
    printer.print(&Progress::Embed {
        done: 40,
        total: 40,
        eta_secs: None,
    });
    assert_eq!(printer.last_step, Some(20));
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
