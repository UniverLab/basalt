//! Runs the real `basalt-rag` binary in temporary folders.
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
use std::process::{Command, Output};

use basalt_rag::embed::fake::FakeEmbedder;
use serde_json::Value;
use tempfile::TempDir;

#[cfg(test)]
fn run(dir: &Path, args: &[&str]) -> Output {
    // The registry of collections lives in a folder of the test's own, never in the home.
    Command::new(env!("CARGO_BIN_EXE_basalt-rag"))
        .args(args)
        .current_dir(dir)
        .env("BASALT_HOME", dir.join(".home"))
        .output()
        .expect("basalt-rag runs")
}

#[cfg(test)]
fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

#[cfg(test)]
fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

/// Builds a collection through the library with the fake embedder: the binary's
/// `sync` would download the real model, which tests never do.
#[cfg(test)]
fn collection_with_note(note: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    basalt_rag::init(dir.path()).expect("init");
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    fs::write(dir.path().join("notes/a.md"), note).expect("note written");
    basalt_rag::sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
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
    let output = run(dir.path(), &["query", "calibracion", "--mode", "words"]);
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
    let output = run(&sub, &["query", "gearbox", "--mode", "words"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("notes/a.md"));
}

#[test]
fn query_json_has_version_and_results() {
    let dir = collection_with_note("The gearbox needs oil.\n");
    let output = run(
        dir.path(),
        &["query", "gearbox", "--json", "--mode", "words"],
    );
    assert!(output.status.success());
    let document: Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert_eq!(document["version"], 4);
    assert_eq!(document["pending_files"], 0);
    assert_eq!(document["mode"], "words");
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
    assert_eq!(document["version"], 4);
    assert_eq!(document["error"]["code"], "no_collection");
    assert!(document["error"]["message"]
        .as_str()
        .expect("message")
        .contains("basalt-rag init"));
}

#[test]
fn query_with_no_words_is_a_usage_error() {
    let dir = collection_with_note("Some words.\n");
    let output = run(dir.path(), &["query"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn sync_with_an_unsupported_model_fails_before_any_download() {
    let dir = collection_with_note("Some words.\n");
    fs::write(
        dir.path().join("basalt.toml"),
        "model = \"someone/other-model\"\n",
    )
    .expect("config rewritten");
    let output = run(dir.path(), &["sync"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("someone/other-model is not supported"),
        "stderr: {}",
        stderr(&output)
    );
    assert!(stdout(&output).is_empty(), "stdout: {}", stdout(&output));
}

#[test]
fn hybrid_query_refuses_an_index_built_with_another_model() {
    let dir = collection_with_note("The gearbox needs oil.\n");
    fs::write(
        dir.path().join("basalt.toml"),
        "model = \"someone/other-model\"\n",
    )
    .expect("config rewritten");
    let output = run(dir.path(), &["query", "gearbox"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("sync"),
        "stderr: {}",
        stderr(&output)
    );
    assert!(stdout(&output).is_empty(), "stdout: {}", stdout(&output));
}

#[test]
fn status_outside_a_collection_exits_one() {
    let dir = TempDir::new().expect("temp dir");
    let output = run(dir.path(), &["status"]);
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("basalt-rag"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn status_json_has_version_one_and_the_same_verdict_as_the_text() {
    let dir = TempDir::new().expect("temp dir");
    assert!(run(dir.path(), &["init"]).status.success());
    let output = run(dir.path(), &["status", "--json"]);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let json: Value = serde_json::from_str(&stdout(&output)).expect("status prints JSON");
    assert_eq!(json["version"], 1);
    assert_eq!(json["verdict"], "out_of_date");
    assert_eq!(json["problems"][0]["fix"], "basalt-rag sync");
}
