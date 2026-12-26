//! The engine without the command line: makes a collection in a temporary folder, syncs it
//! and searches it by words. The embedder is a fake, so nothing is downloaded or sent.
//! Run it with `cargo run -p basalt-rag-core --example search`.

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::{init, query, sync_with, Mode};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(
        dir.path().join("lathe.md"),
        "# Lathe\n\nThe lathe turns wood and metal around a fixed axis.\n",
    )?;
    std::fs::write(
        dir.path().join("gearbox.md"),
        "# Gearbox\n\nThe gearbox changes the ratio between engine and wheels.\n",
    )?;

    let report = sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {})?;
    println!(
        "indexed {} files, {} passages",
        report.files_read, report.passages
    );

    let hits = query(dir.path(), "lathe", Mode::Words, 3, None)?;
    assert!(!hits.is_empty(), "the word lathe must find a note");
    println!("found {} passage(s) for \"lathe\"", hits.len());
    Ok(())
}
