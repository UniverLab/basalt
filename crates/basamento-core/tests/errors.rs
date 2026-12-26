//! Every error a person can meet: its code under `--json` and the words shown to them.

use std::error::Error as _;
use std::io;
use std::path::PathBuf;

use basamento_core::Error;

#[test]
fn every_variant_has_a_stable_code() {
    let cases = [
        (
            Error::NoCollection {
                start: PathBuf::from("/x"),
            },
            "no_collection",
        ),
        (Error::EmptyQuery, "empty_query"),
        (
            Error::Io {
                path: PathBuf::from("/x"),
                source: io::Error::other("boom"),
            },
            "io",
        ),
        (
            Error::Config {
                path: PathBuf::from("/x/basamento.toml"),
                message: "bad".to_owned(),
            },
            "config",
        ),
        (Error::Db("locked".to_owned()), "db"),
        (Error::Model("missing".to_owned()), "model"),
        (
            Error::Network {
                message: "offline".to_owned(),
            },
            "network",
        ),
        (Error::Internal("bug".to_owned()), "internal"),
        (
            Error::ModelMismatch {
                stored: None,
                configured: "m".to_owned(),
            },
            "model_mismatch",
        ),
    ];
    for (error, code) in cases {
        assert_eq!(error.code(), code, "code of {error:?}");
    }
}

#[test]
fn no_collection_names_the_folder_and_the_fix() {
    let text = Error::NoCollection {
        start: PathBuf::from("/notes/here"),
    }
    .to_string();
    assert!(text.contains("/notes/here"));
    assert!(text.contains("basamento init"));
}

#[test]
fn empty_query_gives_an_example() {
    let text = Error::EmptyQuery.to_string();
    assert!(text.contains("no words"));
    assert!(text.contains("basamento query"));
}

#[test]
fn io_error_names_the_path_and_keeps_the_source() {
    let error = Error::Io {
        path: PathBuf::from("/notes/a.md"),
        source: io::Error::other("denied"),
    };
    let text = error.to_string();
    assert!(text.contains("/notes/a.md"));
    assert!(text.contains("denied"));
    assert!(error.source().is_some());
}

#[test]
fn config_error_names_the_file_and_the_reason() {
    let text = Error::Config {
        path: PathBuf::from("/notes/basamento.toml"),
        message: "unknown key".to_owned(),
    }
    .to_string();
    assert!(text.contains("/notes/basamento.toml"));
    assert!(text.contains("unknown key"));
    assert!(text.contains("basamento init"));
}

#[test]
fn db_error_suggests_sync() {
    let text = Error::Db("disk full".to_owned()).to_string();
    assert!(text.contains("disk full"));
    assert!(text.contains("basamento sync"));
}

#[test]
fn model_and_network_messages_are_shown_as_they_are() {
    assert_eq!(Error::Model("gone".to_owned()).to_string(), "gone");
    let network = Error::Network {
        message: "no route".to_owned(),
    };
    assert_eq!(network.to_string(), "no route");
}

#[test]
fn internal_error_asks_for_a_report() {
    let text = Error::Internal("plan broke".to_owned()).to_string();
    assert!(text.contains("plan broke"));
    assert!(text.contains("report"));
}

#[test]
fn model_mismatch_says_which_model_was_used() {
    let stored = Error::ModelMismatch {
        stored: Some("old/model".to_owned()),
        configured: "new/model".to_owned(),
    }
    .to_string();
    assert!(stored.contains("the model old/model"));
    assert!(stored.contains("new/model"));
    let unknown = Error::ModelMismatch {
        stored: None,
        configured: "new/model".to_owned(),
    }
    .to_string();
    assert!(unknown.contains("no recorded model"));
    assert!(unknown.contains("--mode words"));
}

#[test]
fn only_io_errors_have_a_source() {
    assert!(Error::EmptyQuery.source().is_none());
    assert!(Error::Db("x".to_owned()).source().is_none());
}

#[test]
fn sqlite_errors_become_db_errors() {
    let error: Error = rusqlite::Error::InvalidQuery.into();
    assert_eq!(error.code(), "db");
    assert!(error.to_string().contains("basamento sync"));
}
