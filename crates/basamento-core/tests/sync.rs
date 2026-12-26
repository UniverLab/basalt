//! `sync` in temporary folders: what is indexed, what is skipped and why, and what is refused.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::fs;
use std::path::Path;

use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::index::Index;
use basamento_core::{init, sync, sync_with, Error};
use tempfile::TempDir;

#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    dir
}

#[cfg(test)]
fn words_found(root: &Path, words: &str) -> Vec<String> {
    let index = Index::open_existing(root).expect("index exists");
    index
        .search(words, 10)
        .expect("search")
        .into_iter()
        .map(|hit| hit.entry.file)
        .collect()
}

#[test]
fn plain_text_files_are_indexed_too() {
    let dir = collection();
    fs::write(
        dir.path().join("notes/plain.txt"),
        "The lathe needs a new belt.\n",
    )
    .expect("txt");
    let report = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    assert_eq!(report.files_read, 1);
    assert_eq!(report.passages, 1);
    assert_eq!(words_found(dir.path(), "lathe"), vec!["notes/plain.txt"]);
}

#[test]
fn a_model_that_is_not_supported_is_refused_before_anything_is_downloaded() {
    let dir = collection();
    fs::write(
        dir.path().join("basamento.toml"),
        "[embed]\nmodel = \"someone/other-model\"\n",
    )
    .expect("config rewritten");
    fs::write(dir.path().join("notes/a.md"), "A note.\n").expect("note");
    let err = sync(dir.path(), &mut |_| {}).expect_err("unknown model refused");
    match &err {
        Error::Config { message, .. } => assert!(
            message.contains("someone/other-model is not supported"),
            "message: {message}"
        ),
        other => panic!("expected a Config error, got {other:?}"),
    }
    assert!(!dir.path().join(".basamento/index.db").exists());
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_is_skipped_with_its_reason_and_the_rest_is_indexed() {
    use std::os::unix::fs::PermissionsExt;

    let dir = collection();
    fs::write(dir.path().join("notes/a.md"), "The gearbox needs oil.\n").expect("note");
    let locked = dir.path().join("locked");
    fs::create_dir_all(&locked).expect("locked folder");
    fs::write(locked.join("b.md"), "The flywheel is hidden.\n").expect("hidden note");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("locked");

    let readable = fs::read_dir(&locked).is_ok();
    let result = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {});
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("restored");
    if readable {
        // Running as root: permissions do not stop reading, so there is nothing to test.
        return;
    }

    let report = result.expect("sync goes on past the locked folder");
    assert!(
        report
            .skipped
            .iter()
            .any(|(path, reason)| path == "locked" && reason.starts_with("unreadable")),
        "skipped: {:?}",
        report.skipped
    );
    assert_eq!(words_found(dir.path(), "gearbox"), vec!["notes/a.md"]);
    assert!(words_found(dir.path(), "flywheel").is_empty());
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_skipped_with_its_reason_and_the_rest_is_indexed() {
    use std::os::unix::fs::PermissionsExt;

    let dir = collection();
    fs::write(dir.path().join("notes/a.md"), "The gearbox needs oil.\n").expect("note");
    let secret = dir.path().join("notes/secret.md");
    fs::write(&secret, "The flywheel is private.\n").expect("secret note");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("locked file");

    let readable = fs::read(&secret).is_ok();
    let result = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {});
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).expect("restored");
    if readable {
        // Running as root: permissions do not stop reading, so there is nothing to test.
        return;
    }

    let report = result.expect("sync goes on past the unreadable file");
    assert!(
        report.skipped.iter().any(|(path, reason)| {
            path == "notes/secret.md" && reason.starts_with("unreadable")
        }),
        "skipped: {:?}",
        report.skipped
    );
    assert_eq!(report.files_read, 1);
    assert_eq!(words_found(dir.path(), "gearbox"), vec!["notes/a.md"]);
    assert!(words_found(dir.path(), "flywheel").is_empty());
}

#[test]
fn a_zero_passage_limit_is_refused_as_a_config_error_and_no_index_is_written() {
    let dir = collection();
    fs::write(
        dir.path().join("basamento.toml"),
        "[chunk]\nmax_passage_chars = 0\n",
    )
    .expect("config");
    fs::write(dir.path().join("notes/a.txt"), "The gearbox needs oil.\n").expect("note");
    let err = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {})
        .expect_err("a zero limit cannot hold any text");
    assert!(
        matches!(err, Error::Config { ref message, .. } if message.contains("must be above 0")),
        "error: {err}"
    );
    assert!(!dir.path().join(".basamento/index.db").exists());
}

#[test]
fn the_yaml_block_is_left_out_of_the_text_and_its_fields_are_indexed() {
    use basamento_core::contract::Store as _;
    let dir = collection();
    let note = "---\nstatus: open\n---\n\nalpha beta\n";
    fs::write(dir.path().join("notes/a.md"), note).expect("note written");
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    assert!(words_found(dir.path(), "status").is_empty());
    assert_eq!(words_found(dir.path(), "alpha"), ["notes/a.md"]);
    let index = Index::open_existing(dir.path()).expect("index exists");
    assert!(index.field_exists("status").expect("checked"));
    assert_eq!(index.unreadable_count().expect("count"), 0);
}

#[test]
fn a_block_that_cannot_be_read_is_indexed_without_fields_and_counted() {
    use basamento_core::contract::Store as _;
    let dir = collection();
    let note = "---\nstatus: [open\n---\n\nalpha\n";
    fs::write(dir.path().join("notes/a.md"), note).expect("note written");
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    assert_eq!(words_found(dir.path(), "alpha"), ["notes/a.md"]);
    let index = Index::open_existing(dir.path()).expect("index exists");
    assert_eq!(index.unreadable_count().expect("count"), 1);
    assert!(!index.field_exists("status").expect("checked"));
}
