//! Runs the real `basalt-rag` binary in temporary folders.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_basalt-rag"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("basalt-rag runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

fn collection_with_note(note: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    fs::write(dir.path().join("notes/a.md"), note).expect("note written");
    assert!(run(dir.path(), &["sync"]).status.success());
    dir
}

#[test]
fn init_writes_config_index_folder_and_ignore_file() {
    let dir = TempDir::new().expect("temp dir");
    let output = run(dir.path(), &["init"]);
    assert!(output.status.success());
    let config = fs::read_to_string(dir.path().join("basalt.toml")).expect("basalt.toml");
    assert!(config.contains("max_passage_chars = 1600"));
    assert!(config.contains("overlap_chars = 200"));
    let ignore = fs::read_to_string(dir.path().join(".basalt/.gitignore")).expect("ignore file");
    assert_eq!(ignore, "*\n");
    assert!(stdout(&output).contains("basalt-rag sync"));
}

#[test]
fn init_in_a_folder_with_a_collection_changes_nothing() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("basalt.toml"), "overlap_chars = 10\n").expect("config written");
    let output = run(dir.path(), &["init"]);
    assert!(output.status.success());
    let config = fs::read_to_string(dir.path().join("basalt.toml")).expect("basalt.toml");
    assert_eq!(config, "overlap_chars = 10\n");
    assert!(!dir.path().join(".basalt").exists());
    assert!(stdout(&output).contains("nothing was changed"));
}

#[test]
fn query_finds_words_without_accents_or_case() {
    let dir = collection_with_note("# Lab\n\n## Setup\n\nCalibración de la balanza cada semana.\n");
    let output = run(dir.path(), &["query", "calibracion"]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert!(text.contains("Calibración de la balanza"), "output: {text}");
    assert!(text.contains("notes/a.md, lines 3-5"), "output: {text}");
    assert!(text.contains("Lab > Setup"), "output: {text}");
}

#[test]
fn query_without_a_collection_names_init() {
    let dir = TempDir::new().expect("temp dir");
    let output = run(dir.path(), &["query", "anything"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("basalt-rag init"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn sync_without_a_collection_names_init() {
    let dir = TempDir::new().expect("temp dir");
    let output = run(dir.path(), &["sync"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("basalt-rag init"));
}

#[test]
fn subfolder_uses_the_nearest_parent_collection() {
    let dir = collection_with_note("The gearbox needs oil.\n");
    let sub = dir.path().join("notes");
    let output = run(&sub, &["query", "gearbox"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("notes/a.md"));
}

#[test]
fn query_json_has_version_and_results() {
    let dir = collection_with_note("The gearbox needs oil.\n");
    let output = run(dir.path(), &["query", "gearbox", "--json"]);
    assert!(output.status.success());
    let document: Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert_eq!(document["version"], 1);
    assert_eq!(document["query"], "gearbox");
    let first = &document["results"][0];
    assert_eq!(first["file"], "notes/a.md");
    assert_eq!(first["start_line"], 1);
    assert_eq!(first["end_line"], 1);
    assert!(first["text"].as_str().expect("text").contains("gearbox"));
}

#[test]
fn query_json_error_is_json_on_stdout_with_code() {
    let dir = TempDir::new().expect("temp dir");
    let output = run(dir.path(), &["query", "anything", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let document: Value = serde_json::from_str(&stdout(&output)).expect("error is JSON on stdout");
    assert_eq!(document["version"], 1);
    assert_eq!(document["error"]["code"], "no_collection");
    assert!(document["error"]["message"]
        .as_str()
        .expect("message")
        .contains("basalt-rag init"));
}

#[test]
fn sync_reports_read_stored_and_skipped_files_on_one_line() {
    let dir = collection_with_note("Some words here.\n");
    fs::write(dir.path().join("notes/picture.png"), [0u8, 1, 2]).expect("binary written");
    fs::write(dir.path().join("notes/empty.txt"), "  \n").expect("empty written");
    let output = run(dir.path(), &["sync"]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 1, "summary: {text}");
    assert!(
        text.contains("Read 1 file, stored 1 passage"),
        "summary: {text}"
    );
    assert!(
        text.contains("notes/picture.png (unsupported type)"),
        "summary: {text}"
    );
    assert!(text.contains("notes/empty.txt (empty)"), "summary: {text}");
}

#[test]
fn query_with_no_words_is_a_usage_error() {
    let dir = collection_with_note("Some words.\n");
    let output = run(dir.path(), &["query"]);
    assert_eq!(output.status.code(), Some(2));
}
