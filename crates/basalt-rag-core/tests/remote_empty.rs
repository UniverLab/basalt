//! A remote listing that comes back empty over an index with files: refused unless the person
//! passes `--allow-empty`, which then removes those files. The bucket is the crate's in-memory
//! service; nothing touches the network.

#![cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]

use std::path::Path;

use basalt_rag_core::config::Remote;
use basalt_rag_core::contract::{Parser, Source};
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::error::Result;
use basalt_rag_core::init::{init, state_dir};
use basalt_rag_core::pipeline;
use basalt_rag_core::remote::RemoteSource;
use basalt_rag_core::sync::{sync_stages, Stages, SyncReport};
use basalt_rag_core::Progress;
use opendal::{services, Operator};
use tempfile::TempDir;

#[cfg(test)]
fn bucket(files: &[(&str, &str)]) -> Operator {
    let operator = Operator::new(services::Memory::default()).expect("memory service");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    for (path, text) in files {
        runtime
            .block_on(async { operator.write(path, text.as_bytes().to_vec()).await })
            .expect("object written");
    }
    operator
}

#[cfg(test)]
fn remote_source(operator: Operator) -> RemoteSource {
    let remote = Remote::Gdrive {
        folder: "docs".into(),
        access_token_env: None,
    };
    RemoteSource::over(operator, &remote).expect("source")
}

/// One sync of the collection at `root` over `source`, with `allow_empty` as given.
#[cfg(test)]
fn sync_with(root: &Path, source: &dyn Source, allow_empty: bool) -> Result<SyncReport> {
    let config = basalt_rag_core::config::load_env(root, None).expect("config");
    let runner = pipeline::pdf_runner().expect("runner");
    let parser = pipeline::parser(root, &runner);
    let chunker = pipeline::chunker();
    let stages = Stages {
        source,
        parser: parser.as_ref() as &dyn Parser,
        chunker: chunker.as_ref(),
        guard_empty: true,
        allow_empty,
    };
    let (mut store, _) = pipeline::open_for_sync(&state_dir(root, None)).expect("store");
    let mut cache = basalt_rag_core::cache::Cache::open(root).expect("cache");
    let mut embedder = FakeEmbedder::new();
    sync_stages(
        &stages,
        store.as_mut(),
        &mut embedder,
        &mut cache,
        &config.chunk,
        &config.embed.provider,
        &mut |_: Progress| {},
    )
}

/// Indexes two files, then syncs over an empty bucket. Returns the root and the second result.
#[cfg(test)]
fn empty_after_two_files(allow_empty: bool) -> (TempDir, Result<SyncReport>) {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    let full = remote_source(bucket(&[
        ("a.md", "Alpha note about calibration."),
        ("b.md", "Beta note about sensors."),
    ]));
    sync_with(dir.path(), &full, false).expect("first sync");
    let empty = remote_source(bucket(&[]));
    let result = sync_with(dir.path(), &empty, allow_empty);
    (dir, result)
}

#[cfg(test)]
fn files_in_index(root: &Path) -> usize {
    let (store, _) = pipeline::open_for_sync(&state_dir(root, None)).expect("store");
    store.files().expect("files").len()
}

#[test]
fn an_empty_listing_over_an_index_with_files_is_refused_without_allow_empty() {
    let (dir, result) = empty_after_two_files(false);
    let message = result.expect_err("refused").to_string();
    assert!(message.contains("--allow-empty"), "{message}");
    assert_eq!(files_in_index(dir.path()), 2, "nothing was removed");
}

#[test]
fn an_empty_listing_with_allow_empty_removes_the_files_it_held() {
    let (dir, result) = empty_after_two_files(true);
    let report = result.expect("accepted");
    assert_eq!(report.removed, 2);
    assert_eq!(files_in_index(dir.path()), 0);
}
