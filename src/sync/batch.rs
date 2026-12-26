//! The batches of one sync: each batch of listed items is read, chunked, embedded and
//! committed before the next one is read. A folder is one batch; a remote source is one
//! object at a time, so an interrupted sync keeps what it has read.

use std::collections::HashMap;

use super::{chunk_changed, decide, embed_missing, sentence_vectors, Stages};
use crate::cache::{Cache, PARSE};
use crate::chunk::{cut_for, Chars};
use crate::config;
use crate::contract::{Cut, FileRecord, Item, Measure, Store};
use crate::embed::{Embedder, TokenMeasure};
use crate::error::Result;
use crate::Progress;

/// Objects a remote source reads and commits one at a time: an interrupted sync keeps what it
/// has read, and the next one does not download it again.
pub(super) const REMOTE_BATCH: usize = 1;

/// What a sync holds besides its inputs: the store, the embedder, the cache and progress.
pub(super) struct Sinks<'a> {
    pub(super) store: &'a mut dyn Store,
    pub(super) embedder: &'a mut dyn Embedder,
    pub(super) cache: &'a mut Cache,
    pub(super) progress: &'a mut dyn FnMut(Progress),
}

/// The settings of one sync that every batch shares.
pub(super) struct Run<'a> {
    pub(super) stages: Stages<'a>,
    pub(super) chunk: &'a config::Chunk,
    pub(super) provider: &'a str,
    pub(super) model: String,
    pub(super) chunking: String,
    /// The model and chunking the index holds until the last batch is committed: an
    /// interrupted rebuild then starts again instead of mixing old and new vectors.
    pub(super) previous: (String, String),
    /// Whether the index already holds files, so that `previous` must stay until the end.
    pub(super) keep_previous: bool,
    pub(super) rebuild: bool,
    pub(super) stored: HashMap<String, FileRecord>,
}

/// Listed items that are read, embedded and committed together.
pub(super) struct Batch<'a> {
    items: &'a [Item],
    /// Indexed files to drop; only the last batch carries them.
    gone: Vec<String>,
    last: bool,
}

/// What one batch adds to the sync report.
#[derive(Default)]
pub(super) struct Totals {
    pub(super) indexed: usize,
    pub(super) added: usize,
    pub(super) changed: usize,
    pub(super) embedded: usize,
    pub(super) damaged: usize,
}

impl Totals {
    pub(super) fn add(&mut self, part: &Totals) {
        self.indexed += part.indexed;
        self.added += part.added;
        self.changed += part.changed;
        self.embedded += part.embedded;
        self.damaged += part.damaged;
    }
}

/// Splits the listing into batches. A remote listing goes one object at a time; a folder goes
/// in one batch, as it always did.
pub(super) fn batches(items: &[Item], one_by_one: bool, removed: Vec<String>) -> Vec<Batch<'_>> {
    let size = if one_by_one {
        REMOTE_BATCH
    } else {
        items.len().max(1)
    };
    let groups: Vec<&[Item]> = if items.is_empty() {
        vec![items]
    } else {
        items.chunks(size).collect()
    };
    let last = groups.len() - 1;
    groups
        .into_iter()
        .enumerate()
        .map(|(number, items)| {
            let is_last = number == last;
            Batch {
                items,
                gone: if is_last { removed.clone() } else { Vec::new() },
                last: is_last,
            }
        })
        .collect()
}

/// Reads, chunks, embeds and commits one batch of items.
pub(super) fn sync_batch(
    run: &Run,
    io: &mut Sinks,
    batch: &Batch,
    skipped: &mut Vec<(String, String)>,
) -> Result<Totals> {
    let mut plan = decide(
        &run.stages,
        batch.items,
        &run.stored,
        run.rebuild,
        io.cache,
        skipped,
    )?;
    plan.removed = batch.gone.clone();
    io.cache.put_all(PARSE, &plan.parse_puts)?;
    let (sentence_vectors, sentence_damaged) = if run.chunk.strategy == "semantic" {
        sentence_vectors(
            &plan.changed,
            io.cache,
            io.embedder,
            run.provider,
            &run.model,
        )?
    } else {
        (HashMap::new(), 0)
    };
    let chunked = {
        let token_measure = TokenMeasure(&*io.embedder);
        let measure: &dyn Measure = if run.chunk.unit == "tokens" {
            &token_measure
        } else {
            &Chars
        };
        let cut = Cut {
            model: Some(&token_measure),
            ..cut_for(run.chunk, measure)?
        };
        chunk_changed(&plan.changed, run.stages.chunker, &cut, &sentence_vectors)?
    };
    let vectors = embed_missing(
        io.store,
        io.embedder,
        io.cache,
        run.provider,
        &chunked.passages,
        &run.model,
        io.progress,
    )?;
    let (model, chunking) = if batch.last || !run.keep_previous {
        (run.model.as_str(), run.chunking.as_str())
    } else {
        (run.previous.0.as_str(), run.previous.1.as_str())
    };
    io.store.apply(&plan.commit(chunked, model, chunking))?;
    Ok(Totals {
        indexed: plan.indexed,
        added: plan.added,
        changed: plan.changed.len(),
        embedded: vectors.embedded,
        damaged: plan.damaged + vectors.damaged + sentence_damaged,
    })
}
