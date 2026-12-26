//! Sync, query and model-file behaviour, with the deterministic fake embedder.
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

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::fetch::{ensure_file, Asset, Fetcher, MODEL};
use basalt_rag_core::{query, sync_with, to_json, Answer, CollectionHit, Error, Mode, Progress};
use tempfile::TempDir;

#[cfg(test)]
fn collection(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    basalt_rag_core::init(dir.path()).expect("init");
    for (name, text) in notes {
        fs::write(dir.path().join(name), text).expect("note written");
    }
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    dir
}

/// Writes fixed bytes in place of a download.
struct Writes(&'static [u8]);

impl Fetcher for Writes {
    fn download(&self, _url: &str, dest: &Path) -> Result<(), String> {
        fs::write(dest, self.0).map_err(|err| err.to_string())
    }
}

/// Behaves like a machine with no network.
struct Offline;

impl Fetcher for Offline {
    fn download(&self, _url: &str, _dest: &Path) -> Result<(), String> {
        Err("no route to host".to_owned())
    }
}

#[test]
fn a_second_sync_replaces_the_vectors_and_meaning_finds_the_passage() {
    let dir = collection(&[("a.md", "The gearbox needs oil.\n")]);
    let report = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("second sync");
    assert_eq!(report.passages, 1);
    let mut embedder = FakeEmbedder::new();
    let hits = query(
        dir.path(),
        "The gearbox needs oil.",
        Mode::Meaning,
        5,
        Some(&mut embedder),
    )
    .expect("meaning query");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].ranks.meaning, Some(1));
    assert_eq!(hits[0].found_by, Mode::Meaning);
}

#[test]
fn hybrid_hits_report_both_ranks_and_the_json_names_the_mode() {
    let dir = collection(&[("a.md", "The gearbox needs oil.\n")]);
    let mut embedder = FakeEmbedder::new();
    let hits = query(dir.path(), "gearbox", Mode::Hybrid, 5, Some(&mut embedder)).expect("query");
    assert_eq!(hits[0].found_by, Mode::Hybrid);
    assert_eq!(hits[0].ranks.words, Some(1));
    assert!(hits[0].ranks.meaning.is_some());
    let answer = Answer {
        hits: hits
            .into_iter()
            .map(|hit| CollectionHit {
                collection: "notes".to_owned(),
                uri: None,
                hit,
            })
            .collect(),
        ..Answer::default()
    };
    let document = to_json("gearbox", Mode::Hybrid, &answer);
    assert_eq!(document["version"], 4);
    assert_eq!(document["results"][0]["collection"], "notes");
    assert_eq!(document["mode"], "hybrid");
    assert_eq!(document["results"][0]["found_by"], "hybrid");
    assert_eq!(document["results"][0]["ranks"]["words"], 1);
}

#[test]
fn a_model_change_refuses_meaning_and_words_still_work() {
    let dir = TempDir::new().expect("temp dir");
    basalt_rag_core::init(dir.path()).expect("init");
    fs::write(dir.path().join("a.md"), "The gearbox needs oil.\n").expect("note");
    sync_with(
        dir.path(),
        &mut FakeEmbedder::with_model("other/model"),
        &mut |_| {},
    )
    .expect("sync");
    let mut embedder = FakeEmbedder::new();
    let refused = query(dir.path(), "gearbox", Mode::Meaning, 5, Some(&mut embedder));
    match refused {
        Err(err @ Error::ModelMismatch { .. }) => {
            assert!(
                err.to_string().contains("`basalt-rag sync`"),
                "message: {err}"
            );
            assert_eq!(err.code(), "model_mismatch");
        }
        other => panic!("expected a model mismatch, got {other:?}"),
    }
    let words = query(dir.path(), "gearbox", Mode::Words, 5, None).expect("words query");
    assert_eq!(words.len(), 1);
}

#[test]
fn an_interrupted_sync_keeps_the_previous_index() {
    let dir = collection(&[("a.md", "The gearbox needs oil.\n")]);
    let big: String = (0..40)
        .map(|n| format!("# Section {n}\n\nText {n}.\n\n"))
        .collect();
    fs::write(dir.path().join("b.md"), big).expect("big note");
    let result = sync_with(
        dir.path(),
        &mut FakeEmbedder::new().failing_after(1),
        &mut |_| {},
    );
    assert!(matches!(result, Err(Error::Model(_))), "result: {result:?}");
    let words = query(dir.path(), "gearbox", Mode::Words, 5, None).expect("old index usable");
    assert_eq!(words[0].entry.file, "a.md");
    let new_words = query(dir.path(), "Section", Mode::Words, 5, None).expect("query");
    assert!(
        new_words.is_empty(),
        "a failed sync must not leave new passages"
    );
}

#[test]
fn progress_reports_every_batch_and_finishes_at_the_total() {
    let big: String = (0..40)
        .map(|n| format!("# Part {n}\n\nWords {n}.\n\n"))
        .collect();
    // A fresh folder: the first sync embeds everything, so every batch is reported.
    let dir = TempDir::new().expect("temp dir");
    basalt_rag_core::init(dir.path()).expect("init");
    fs::write(dir.path().join("big.md"), &big).expect("note written");
    let mut events = Vec::new();
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |event| {
        events.push(event)
    })
    .expect("sync");
    let embeds: Vec<&Progress> = events
        .iter()
        .filter(|e| matches!(e, Progress::Embed { .. }))
        .collect();
    assert_eq!(embeds.len(), 3, "events: {events:?}");
    assert!(matches!(embeds[2], Progress::Embed { done, total, .. } if done == total));
}

#[test]
fn a_file_that_fails_its_hash_is_deleted_and_the_download_fails() {
    let dir = TempDir::new().expect("temp dir");
    let result = ensure_file(dir.path(), &MODEL, &Writes(b"not the model"), &mut |_| {});
    assert!(matches!(result, Err(Error::Model(_))), "result: {result:?}");
    assert!(!dir.path().join(MODEL.file).exists());
    assert_eq!(
        fs::read_dir(dir.path()).expect("dir").count(),
        0,
        "no temp file left"
    );
}

#[test]
fn an_existing_file_that_fails_its_hash_is_deleted() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join(MODEL.file), b"damaged").expect("damaged file");
    let result = ensure_file(dir.path(), &MODEL, &Offline, &mut |_| {});
    assert!(matches!(result, Err(Error::Model(_))));
    assert!(!dir.path().join(MODEL.file).exists());
}

#[test]
fn an_offline_download_names_the_file_and_its_address() {
    let dir = TempDir::new().expect("temp dir");
    let mut events = Vec::new();
    let result = ensure_file(dir.path(), &MODEL, &Offline, &mut |event| {
        events.push(event)
    });
    let Err(Error::Network { message }) = result else {
        panic!("expected a network error");
    };
    assert!(message.contains("model.onnx"), "message: {message}");
    assert!(message.contains(MODEL.url), "message: {message}");
    assert!(matches!(
        events[0],
        Progress::Download {
            name: "model.onnx",
            ..
        }
    ));
}

#[test]
fn sync_reports_each_file_it_skips_and_why() {
    let dir = TempDir::new().expect("temp dir");
    basalt_rag_core::init(dir.path()).expect("init");
    fs::write(dir.path().join("note.md"), "Some words.\n").expect("note");
    fs::write(dir.path().join("pic.png"), [0_u8, 1, 2]).expect("binary");
    fs::write(dir.path().join("empty.txt"), "  \n").expect("empty");
    fs::write(dir.path().join("bad.txt"), [0xff, 0xfe, b'a']).expect("not utf-8");
    let report = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    assert_eq!(report.files_read, 1);
    assert_eq!(report.passages, 1);
    let reason = |file: &str| {
        report
            .skipped
            .iter()
            .find(|(name, _)| name == file)
            .map(|(_, reason)| reason.as_str())
    };
    assert_eq!(reason("pic.png"), Some("unsupported type"));
    assert_eq!(reason("empty.txt"), Some("empty"));
    assert_eq!(reason("bad.txt"), Some("not UTF-8"));
    assert!(reason("note.md").is_none());
}

#[test]
fn a_file_with_the_pinned_hash_is_accepted_without_download() {
    let dir = TempDir::new().expect("temp dir");
    let asset = Asset {
        name: "fixture",
        url: "https://example.invalid/fixture",
        file: "fixture.bin",
        bytes: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };
    fs::write(dir.path().join(asset.file), b"abc").expect("fixture");
    let path = ensure_file(dir.path(), &asset, &Offline, &mut |_| {}).expect("already verified");
    assert_eq!(path, dir.path().join("fixture.bin"));
}
