//! `basalt.toml`: loading, checking and finding the collection root.

use std::fs;

use basalt_rag::config::{self, Config, CONFIG_FILE, TEMPLATE};
use basalt_rag::embed::MODEL_ID;
use basalt_rag::{Error, Result};
use tempfile::TempDir;

#[cfg(test)]
fn write_config(text: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join(CONFIG_FILE), text).expect("config written");
    dir
}

#[cfg(test)]
fn load_error(text: &str) -> String {
    let dir = write_config(text);
    match config::load(dir.path()) {
        Err(Error::Config { message, .. }) => message,
        other => panic!("expected a config error, got {other:?}"),
    }
}

#[test]
fn template_loads_to_the_defaults() {
    let dir = write_config(TEMPLATE);
    let loaded = config::load(dir.path()).expect("template is valid");
    assert_eq!(loaded, Config::default());
    assert_eq!(loaded.model, MODEL_ID);
}

#[test]
fn missing_file_is_an_io_error_naming_it() {
    let dir = TempDir::new().expect("temp dir");
    match config::load(dir.path()) {
        Err(Error::Io { path, .. }) => assert!(path.ends_with(CONFIG_FILE)),
        other => panic!("expected an io error, got {other:?}"),
    }
}

#[test]
fn invalid_toml_is_a_config_error() {
    let message = load_error("max_passage_chars = [");
    assert!(!message.is_empty());
}

#[test]
fn unknown_key_is_refused() {
    let message = load_error("chunk_size = 10\n");
    assert!(message.contains("chunk_size"), "message was {message}");
}

#[test]
fn blank_model_is_refused() {
    let message = load_error("model = \"   \"\n");
    assert_eq!(message, "model must name an embedding model");
}

#[test]
fn zero_passage_length_is_refused() {
    let message = load_error("max_passage_chars = 0\noverlap_chars = 0\n");
    assert!(message.contains("max_passage_chars must be above 0"));
}

#[test]
fn overlap_as_long_as_the_passage_is_refused() {
    let message = load_error("max_passage_chars = 100\noverlap_chars = 100\n");
    assert!(message.contains("overlap_chars must be smaller"));
}

#[test]
fn values_within_limits_are_accepted() {
    let dir = write_config("max_passage_chars = 100\noverlap_chars = 99\n");
    let loaded = config::load(dir.path()).expect("valid");
    assert_eq!(loaded.max_passage_chars, 100);
    assert_eq!(loaded.overlap_chars, 99);
}

#[test]
fn find_root_walks_up_from_a_subfolder() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join(CONFIG_FILE), TEMPLATE).expect("config");
    let deep = dir.path().join("a/b");
    fs::create_dir_all(&deep).expect("folders");
    let root = config::find_root(&deep).expect("root found");
    assert_eq!(root, dir.path().canonicalize().expect("canonical"));
}

#[test]
fn find_root_is_none_for_a_missing_folder() {
    let dir = TempDir::new().expect("temp dir");
    assert!(config::find_root(&dir.path().join("nope")).is_none());
}

#[test]
fn collection_root_reports_a_missing_collection() -> Result<()> {
    let dir = TempDir::new().expect("temp dir");
    match config::collection_root(dir.path()) {
        Err(Error::NoCollection { start }) => assert_eq!(start, dir.path()),
        other => panic!("expected no_collection, got {other:?}"),
    }
    fs::write(dir.path().join(CONFIG_FILE), TEMPLATE).expect("config");
    assert!(config::collection_root(dir.path())?.is_dir());
    Ok(())
}
