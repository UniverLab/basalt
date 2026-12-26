//! Collections through the real `basamento` binary: names, the registry, several
//! collections in one search, and what happens when one of them is missing or broken.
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
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::index::index_path;
use serde_json::Value;
use tempfile::TempDir;

/// Runs the binary in `cwd`, with the registry in `home`.
#[cfg(test)]
fn bin(cwd: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_basamento"))
        .args(args)
        .current_dir(cwd)
        .env("BASAMENTO_HOME", home)
        .output()
        .expect("basamento runs")
}

#[cfg(test)]
fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

#[cfg(test)]
fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

/// A folder with one note, started and registered under `name` by the binary, and indexed
/// through the library with the fake embedder (the binary's `sync` would download a model).
#[cfg(test)]
fn collection(base: &Path, home: &Path, name: &str, note: &str) -> PathBuf {
    let folder = base.join(name);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("note.md"), note).expect("note");
    let output = bin(&folder, home, &["init", "--name", name]);
    assert!(output.status.success(), "init: {}", stderr(&output));
    basamento_core::sync_with(&folder, &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    folder
}

#[test]
fn init_next_step_names_pdf_files() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = base.path().join("papers");
    fs::create_dir_all(&folder).expect("folder");
    let output = bin(&folder, home.path(), &["init"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("to index the Markdown, text and PDF files in this folder."));
}

#[test]
fn the_name_comes_from_the_folder_unless_name_is_given() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = base.path().join("My Papers");
    fs::create_dir_all(&folder).expect("folder");
    let output = bin(&folder, home.path(), &["init"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Registered it as my-papers."));

    let other = base.path().join("second");
    fs::create_dir_all(&other).expect("folder");
    let output = bin(&other, home.path(), &["init", "--name", "notes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let listed = stdout(&bin(base.path(), home.path(), &["collections"]));
    assert!(listed.contains("my-papers"), "{listed}");
    assert!(listed.contains("notes"), "{listed}");
}

#[test]
fn a_name_taken_by_another_folder_is_refused_with_a_free_suggestion() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let first = base.path().join("x");
    let second = base.path().join("other");
    fs::create_dir_all(&first).expect("folder");
    fs::create_dir_all(&second).expect("folder");
    assert!(bin(&first, home.path(), &["init"]).status.success());
    let output = bin(&second, home.path(), &["init", "--name", "x"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("x-2"), "{}", stderr(&output));
    assert!(
        !second.join("basamento.toml").exists(),
        "nothing written on refusal"
    );
}

#[test]
fn registering_the_same_folder_again_changes_nothing() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = base.path().join("papers");
    fs::create_dir_all(&folder).expect("folder");
    assert!(bin(&folder, home.path(), &["init"]).status.success());
    let before = fs::read_to_string(home.path().join("collections.toml")).expect("registry");
    let output = bin(&folder, home.path(), &["init"]);
    assert!(output.status.success());
    assert!(stdout(&output).contains("It is registered as papers."));
    let after = fs::read_to_string(home.path().join("collections.toml")).expect("registry");
    assert_eq!(before, after);
}

#[test]
fn forget_removes_the_name_and_keeps_the_folder_and_its_index() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = collection(
        base.path(),
        home.path(),
        "papers",
        "The gearbox needs oil.\n",
    );
    let index_before = fs::read(index_path(&folder)).expect("index bytes");
    let output = bin(
        base.path(),
        home.path(),
        &["collections", "forget", "papers"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(folder.join("note.md").is_file());
    assert_eq!(
        fs::read(index_path(&folder)).expect("index bytes"),
        index_before
    );
    let listed = stdout(&bin(base.path(), home.path(), &["collections"]));
    assert!(!listed.contains("papers"), "{listed}");
}

#[test]
fn a_missing_folder_is_listed_with_dashes_for_its_counts() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = collection(base.path(), home.path(), "notes", "A note.\n");
    fs::remove_dir_all(&folder).expect("folder removed");
    let listed = stdout(&bin(base.path(), home.path(), &["collections"]));
    assert!(listed.contains("notes"), "{listed}");
    assert!(listed.contains("(folder missing)"), "{listed}");
    assert!(listed.contains("-, -, last sync -"), "{listed}");
}

#[test]
fn a_query_across_collections_names_each_result_and_survives_a_broken_one() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    collection(
        base.path(),
        home.path(),
        "papers",
        "The gearbox needs oil.\n",
    );
    let notes = collection(
        base.path(),
        home.path(),
        "notes",
        "Gearbox noise was logged.\n",
    );
    fs::write(index_path(&notes), "not a database").expect("index damaged");

    let output = bin(
        base.path(),
        home.path(),
        &[
            "query",
            "gearbox",
            "--in",
            "papers,notes",
            "--mode",
            "words",
            "--json",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let document: Value = serde_json::from_str(&stdout(&output)).expect("JSON");
    assert_eq!(document["version"], 4);
    assert_eq!(document["results"][0]["collection"], "papers");
    assert_eq!(document["problems"][0]["collection"], "notes");
    assert!(stderr(&output).contains("notes"), "{}", stderr(&output));
}

#[test]
fn all_finds_every_collection_and_reports_a_missing_one() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    collection(base.path(), home.path(), "papers", "Torque figures.\n");
    collection(base.path(), home.path(), "notes", "Torque on a bolt.\n");
    let gone = collection(base.path(), home.path(), "archive", "Torque history.\n");
    fs::remove_dir_all(&gone).expect("folder removed");

    let output = bin(
        base.path(),
        home.path(),
        &["query", "torque", "--all", "--mode", "words", "--json"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let document: Value = serde_json::from_str(&stdout(&output)).expect("JSON");
    let results = document["results"].as_array().expect("results");
    assert_eq!(results.len(), 2, "{document}");
    assert_eq!(document["problems"][0]["collection"], "archive");
    assert_eq!(document["problems"][0]["code"], "missing_folder");
}

#[test]
fn an_unknown_name_is_an_error_that_lists_the_known_ones() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = collection(base.path(), home.path(), "papers", "Words here.\n");
    let output = bin(&folder, home.path(), &["query", "words", "--in", "nope"]);
    assert_eq!(output.status.code(), Some(1));
    let message = stderr(&output);
    assert!(message.contains("nope"), "{message}");
    assert!(message.contains("papers"), "{message}");
}

#[test]
fn outside_any_collection_a_query_fails_and_names_the_registered_ones() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    collection(base.path(), home.path(), "papers", "Gearbox oil.\n");
    let loose = base.path().join("loose");
    fs::create_dir_all(&loose).expect("folder");
    let output = bin(
        &loose,
        home.path(),
        &["query", "gearbox", "--mode", "words"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("papers"), "{}", stderr(&output));
}

#[test]
fn a_query_fails_only_when_every_collection_it_searched_failed() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    collection(base.path(), home.path(), "papers", "Torque figures.\n");
    let gone = collection(base.path(), home.path(), "archive", "Torque history.\n");
    fs::remove_dir_all(&gone).expect("folder removed");

    let only_gone = bin(
        base.path(),
        home.path(),
        &["query", "torque", "--in", "archive", "--mode", "words"],
    );
    assert_eq!(only_gone.status.code(), Some(1));
    assert!(
        stderr(&only_gone).contains("archive"),
        "{}",
        stderr(&only_gone)
    );

    let mixed = bin(
        base.path(),
        home.path(),
        &[
            "query",
            "torque",
            "--in",
            "papers,archive",
            "--mode",
            "words",
        ],
    );
    assert!(mixed.status.success(), "{}", stderr(&mixed));
    assert!(stdout(&mixed).contains("[papers]"), "{}", stdout(&mixed));
}

#[test]
fn a_word_search_loads_no_model() {
    let base = TempDir::new().expect("temp dir");
    let home = TempDir::new().expect("home");
    let folder = collection(base.path(), home.path(), "papers", "Calibration weekly.\n");
    let output = bin(
        &folder,
        home.path(),
        &["query", "calibration", "--mode", "words"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        !stderr(&output).contains("Downloading"),
        "{}",
        stderr(&output)
    );
    assert!(stdout(&output).contains("[papers]"), "{}", stdout(&output));
}
