//! `watch` end to end, in temporary folders: real file events, the fake embedder, and the
//! sync that decides what changed. No network, and no test touches the user's folders.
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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use basalt_rag_core::config;
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::Embedder;
use basalt_rag_core::error::Result;
use basalt_rag_core::init;
use basalt_rag_core::watch::lazy::Loader;
use basalt_rag_core::watch::{self, Ended};
use tempfile::TempDir;

/// How long a change may take to appear in the watcher's output.
const WITHIN: Duration = Duration::from_secs(10);

#[cfg(test)]
fn fake_loader(_: &Path, _: &config::Embed) -> Result<Box<dyn Embedder>> {
    Ok(Box::new(FakeEmbedder::new()))
}

#[cfg(test)]
static LOADS_WITHOUT_CHANGES: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
fn counting_loader(_: &Path, _: &config::Embed) -> Result<Box<dyn Embedder>> {
    LOADS_WITHOUT_CHANGES.fetch_add(1, Ordering::SeqCst);
    Ok(Box::new(FakeEmbedder::new()))
}

#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    dir
}

#[cfg(test)]
fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, text).expect("file written");
}

/// Starts a watcher on `root` in its own thread. Its lines arrive on the returned channel.
#[cfg(test)]
fn start(root: &Path, stop: &'static AtomicBool, load: Loader) -> Receiver<String> {
    let (lines_tx, lines_rx) = mpsc::channel();
    let root = root.to_path_buf();
    thread::spawn(move || {
        let mut out = |line: String| {
            let _ = lines_tx.send(line);
        };
        let _ = watch::watch_collection(&root, None, "notes", stop, load, &mut out);
    });
    lines_rx
}

/// Waits for the next line that contains `text`, up to [`WITHIN`].
#[cfg(test)]
fn expect_line(lines: &Receiver<String>, text: &str) -> Option<String> {
    let deadline = Instant::now() + WITHIN;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = lines.recv_timeout(left).ok()?;
        if line.contains(text) {
            return Some(line);
        }
    }
}

#[test]
fn a_new_file_is_reported_within_ten_seconds() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "# First\n\nThe first note.\n");
    static STOP: AtomicBool = AtomicBool::new(false);
    let lines = start(dir.path(), &STOP, fake_loader);

    let first = expect_line(&lines, "notes: +1 ~0 -0").expect("the first line within ten seconds");
    assert!(first.contains("embedded"), "{first}");

    write(
        dir.path(),
        "notes/b.md",
        "# Second\n\nA note added later.\n",
    );
    let second = expect_line(&lines, "notes: +1 ~0 -0").expect("the change within ten seconds");
    assert!(second.contains("embedded"), "{second}");
    STOP.store(true, Ordering::SeqCst);
}

#[test]
fn a_second_watcher_leaves_the_collection_alone() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "# First\n\nText.\n");
    static STOP: AtomicBool = AtomicBool::new(false);
    let lines = start(dir.path(), &STOP, fake_loader);
    expect_line(&lines, "notes: +1").expect("the first update");

    let mut said = Vec::new();
    let ended =
        watch::watch_collection(dir.path(), None, "notes", &STOP, fake_loader, &mut |line| {
            said.push(line);
        })
        .expect("second watcher returns");
    assert_eq!(ended, Ended::Busy);
    assert!(
        said.iter().any(|line| line.contains("another watcher")),
        "{said:?}"
    );
    STOP.store(true, Ordering::SeqCst);
}

#[test]
fn a_collection_without_changes_never_loads_the_model() {
    let dir = collection();
    static STOP: AtomicBool = AtomicBool::new(false);
    let lines = start(dir.path(), &STOP, counting_loader);
    expect_line(&lines, "notes: +0 ~0 -0").expect("the startup update");
    assert_eq!(LOADS_WITHOUT_CHANGES.load(Ordering::SeqCst), 0);
    STOP.store(true, Ordering::SeqCst);
}
