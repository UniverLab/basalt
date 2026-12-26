//! A remote sync that is interrupted keeps the objects it has committed: the next sync reads
//! only the rest. The bucket is the crate's in-memory service; nothing touches the network.

#![cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use basalt_rag_core::config::Remote;
use basalt_rag_core::contract::{Listing, Parser, Source};
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::error::Result;
use basalt_rag_core::init::{init, state_dir};
use basalt_rag_core::pipeline;
use basalt_rag_core::remote::RemoteSource;
use basalt_rag_core::sync::{sync_stages, Stages, SyncReport};
use basalt_rag_core::Progress;
use opendal::{services, Operator};
use tempfile::TempDir;

/// A remote source that records each read. Reading `stop_at` panics, as an interruption
/// would. The memory service gives no change mark, so each object gets a fixed one here.
struct Watched {
    inner: RemoteSource,
    reads: RefCell<Vec<String>>,
    stop_at: Option<&'static str>,
}

impl Source for Watched {
    fn list(&self) -> Result<Listing> {
        let mut listing = self.inner.list()?;
        for item in &mut listing.items {
            item.mark = format!("version-{}", item.size);
        }
        Ok(listing)
    }

    fn read(&self, rel: &str) -> Result<Vec<u8>> {
        assert_ne!(self.stop_at, Some(rel), "interrupted while reading {rel}");
        self.reads.borrow_mut().push(rel.to_owned());
        self.inner.read(rel)
    }
}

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
fn watched(operator: Operator, remote: &Remote, stop_at: Option<&'static str>) -> Watched {
    Watched {
        inner: RemoteSource::over(operator, remote).expect("source"),
        reads: RefCell::new(Vec::new()),
        stop_at,
    }
}

/// One sync of the collection at `root` over `source`, with the default settings.
#[cfg(test)]
fn sync_once(root: &Path, source: &dyn Source) -> SyncReport {
    let config = basalt_rag_core::config::load_env(root, None).expect("config");
    let runner = pipeline::pdf_runner().expect("runner");
    let parser = pipeline::parser(root, &runner);
    let chunker = pipeline::chunker();
    let stages = Stages {
        source,
        parser: parser.as_ref() as &dyn Parser,
        chunker: chunker.as_ref(),
        guard_empty: true,
        allow_empty: false,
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
    .expect("sync")
}

#[test]
fn an_interrupted_remote_sync_is_not_read_again_by_the_next_one() {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    let remote = Remote::Gdrive {
        folder: "docs".into(),
        access_token_env: None,
    };
    let objects = [
        ("a.md", "Alpha note about calibration."),
        ("b.md", "Beta note about sensors."),
        ("c.md", "Gamma note about batteries."),
    ];
    let first = watched(bucket(&objects), &remote, Some("b.md"));
    let interrupted = catch_unwind(AssertUnwindSafe(|| sync_once(dir.path(), &first)));
    assert!(interrupted.is_err(), "the first sync must be interrupted");
    assert_eq!(*first.reads.borrow(), ["a.md"]);

    let second = watched(bucket(&objects), &remote, None);
    let report = sync_once(dir.path(), &second);
    assert_eq!(*second.reads.borrow(), ["b.md", "c.md"]);
    assert_eq!(report.files_read, 3);
}
