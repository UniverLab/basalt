//! `sync`: bring the index up to date with the folder. Files whose size and time did not
//! change are not read; a file that was read but has the same content only gets its
//! record refreshed; passages already embedded for the model are never embedded again.
//!
//! The stages meet only through their contracts: a [`Source`] lists and reads the files, a
//! [`Parser`] gives their text, a [`Chunker`] cuts it, an [`Embedder`] embeds it and a
//! [`Store`] keeps the result.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::cache::{self, Cache, Lookup, PARSE, VECTOR};
use crate::chunk::{self, cut_for, Chars};
use crate::commands::Commands;
use crate::commands_consent;
use crate::config;
use crate::contract::{
    Chunker, Commit, Content, Cut, Entry, FileRecord, Item, Measure, Parser, Source, Store,
    CHUNKING_KEY, MODEL_KEY,
};

use crate::embed::{Embedder, TokenMeasure};
use crate::error::{Error, Result};
use crate::frontmatter::Field;
use crate::index;
use crate::init::state_dir;
use crate::lock::SyncLock;
use crate::pipeline::{self, PdfRunner};
use crate::vectors;
use crate::Progress;

mod chunking;
pub(crate) use chunking::{chunk_changed, Chunked};

/// Index key of the commands the files were read with (see [`crate::commands::Commands::state_text`]).
pub const PARSE_COMMANDS_KEY: &str = "parse_commands";

/// How long a sync waits for another sync of the same collection to finish. A watcher
/// holds this lock only while it updates, so a manual sync waits out a short update.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// What a sync read, stored, embedded and skipped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Files indexed after the sync, skipped ones excluded.
    pub files_read: usize,
    /// Passages in the index after the sync.
    pub passages: usize,
    /// Passages that needed a new vector in this sync.
    pub embedded: usize,
    /// Files that were added or whose content changed.
    pub changed: usize,
    /// Files that were not in the index before this sync (a subset of `changed`).
    pub added: usize,
    /// Files that left the index because they were deleted or are no longer part of it.
    pub removed: usize,
    /// Relative path and reason, for every file that was not indexed.
    pub skipped: Vec<(String, String)>,
    /// Whether the index was built again from the folder, because an older index could not
    /// be upgraded.
    pub rebuilt: bool,
    /// Cache entries whose checksum did not match; each was computed again.
    pub damaged: usize,
}

/// The stages a sync runs, each behind its contract.
#[derive(Clone, Copy)]
pub struct Stages<'a> {
    pub source: &'a dyn Source,
    pub parser: &'a dyn Parser,
    pub chunker: &'a dyn Chunker,
}

/// Reads every Markdown and plain text file under `root`, embeds what is new and brings
/// the index up to date. The model is loaded before the index is touched, so a missing
/// model leaves the previous index usable.
pub fn sync(root: &Path, progress: &mut dyn FnMut(Progress)) -> Result<SyncReport> {
    sync_in(root, None, progress)
}

/// Like [`sync`], for the environment `env` (`None` for the settings outside any environment).
pub fn sync_in(
    root: &Path,
    env: Option<&str>,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_in_confirmed(root, env, false, progress)
}

/// Like [`sync_in`]. A remote service that is not this machine needs the person's
/// confirmation first: `assume_yes` gives it (the `--yes` flag). Nothing is sent without it.
pub fn sync_in_confirmed(
    root: &Path,
    env: Option<&str>,
    assume_yes: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    let config = config::load_env(root, env)?;
    commands_consent::confirm_for_sync(root, &config.parse, assume_yes)?;
    confirm_remote(root, env, &config.embed, assume_yes, progress)?;
    let mut embedder = pipeline::embedder(root, &config.embed, progress)?;
    let runner = pipeline::pdf_runner()?;
    sync_with_runner_in(root, env, embedder.as_mut(), progress, &runner)
}

/// Asks before a sync sends text to a remote host that is not this machine.
fn confirm_remote(
    root: &Path,
    env: Option<&str>,
    embed: &config::Embed,
    assume_yes: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let Some(settings) = crate::embed::remote::settings_for(embed)? else {
        return Ok(());
    };
    if !crate::consent::needs_consent(&settings.base_url) {
        return Ok(());
    }
    let preview = crate::preview::preview(root, env)?;
    let tokens = preview.tokens.count();
    crate::consent::for_sync(
        root,
        env,
        &settings,
        tokens,
        embed.price_per_million_tokens,
        assume_yes,
        progress,
    )
}

/// Like [`sync`], with the embedder given by the caller. Tests use this with a fake.
pub fn sync_with(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_with_runner(root, embedder, progress, &pipeline::pdf_runner()?)
}

/// Like [`sync_with`], for the environment `env`.
pub fn sync_with_in(
    root: &Path,
    env: Option<&str>,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_with_runner_in(root, env, embedder, progress, &pipeline::pdf_runner()?)
}

/// Like [`sync_with`], with the program that reads PDFs given by the caller. Tests use this
/// to read PDFs with the `basalt-rag` binary and to inject failures.
pub fn sync_with_runner(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    sync_with_runner_in(root, None, embedder, progress, runner)
}

/// Like [`sync_with_runner`], for the environment `env`; takes that environment's lock.
pub fn sync_with_runner_in(
    root: &Path,
    env: Option<&str>,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    let state = state_dir(root, env);
    let _lock = SyncLock::acquire_in(&state, LOCK_WAIT)?.ok_or(Error::Busy)?;
    sync_locked_with(root, env, embedder, progress, runner)
}

/// The work of a sync, for a caller that already holds the [`SyncLock`].
pub fn sync_locked(
    root: &Path,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_locked_in(root, None, embedder, progress)
}

/// Like [`sync_locked`], for the environment `env`.
pub fn sync_locked_in(
    root: &Path,
    env: Option<&str>,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    sync_locked_with(root, env, embedder, progress, &pipeline::pdf_runner()?)
}

/// Wires the default stages to the folder and its index, then runs the sync.
fn sync_locked_with(
    root: &Path,
    env: Option<&str>,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    let config = config::load_env(root, env)?;
    sync_into(
        root,
        &state_dir(root, env),
        &config,
        embedder,
        progress,
        runner,
    )
}

/// Brings the index in `state` up to date with the folder of `root`, split and embedded as
/// `config` says. The collection's own index is `state_dir(root, env)`; the matrix of
/// `eval --matrix` gives its own temporary `state`. The caller holds any lock.
pub fn sync_into(
    root: &Path,
    state: &Path,
    config: &config::Config,
    embedder: &mut dyn Embedder,
    progress: &mut dyn FnMut(Progress),
    runner: &PdfRunner,
) -> Result<SyncReport> {
    if embedder.dimensions() == 0 {
        // A remote service whose size was not configured tells it in its first answer.
        embedder.embed_passages(&[" "])?;
    }
    let (mut store, rebuilt) = pipeline::open_for_sync_sized(state, embedder.dimensions())?;
    let commands = Commands::from_parse(
        &config.parse,
        commands_consent::is_confirmed(root, &config.parse),
    );
    let source = pipeline::source_with(root, &config.source, &commands.extensions());
    let parser = pipeline::parser_with(root, runner, commands);
    let chunker = pipeline::chunker();
    let stages = Stages {
        source: source.as_ref(),
        parser: parser.as_ref(),
        chunker: chunker.as_ref(),
    };
    let mut cache = Cache::open(root)?;
    let mut report = sync_stages(
        &stages,
        store.as_mut(),
        embedder,
        &mut cache,
        &config.chunk,
        &config.embed.provider,
        progress,
    )?;
    report.rebuilt = rebuilt;
    if let Some(tokens) = embedder.service_tokens().filter(|count| *count > 0) {
        progress(Progress::Notice {
            text: format!("The service reported {tokens} tokens for the texts it embedded."),
        });
    }
    Ok(report)
}

/// Runs one sync over the given stages and store. Only the contracts are used here.
pub fn sync_stages(
    stages: &Stages,
    store: &mut dyn Store,
    embedder: &mut dyn Embedder,
    cache: &mut Cache,
    chunk: &config::Chunk,
    provider: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<SyncReport> {
    let listing = stages.source.list()?;
    let mut skipped = listing.skipped;
    let model = embedder.model_id().to_owned();
    let chunking = config::chunking_text(chunk);
    // A different model means every vector is stale, and other passage settings mean every
    // passage is cut differently; either way every file is read again.
    // The commands a file was read with are part of what it was read with: a change of them
    // reads every file again, and so does confirming commands that were pending.
    let state = stages.parser.state();
    let rebuild = store.meta_get(MODEL_KEY)?.as_deref() != Some(model.as_str())
        || store.meta_get(CHUNKING_KEY)?.as_deref() != Some(chunking.as_str())
        || store.meta_get(PARSE_COMMANDS_KEY)?.unwrap_or_default() != state;
    let stored: HashMap<String, FileRecord> = store
        .files()?
        .into_iter()
        .map(|record| (record.path.clone(), record))
        .collect();
    let plan = decide(
        stages,
        &listing.items,
        &stored,
        rebuild,
        cache,
        &mut skipped,
    )?;
    cache.put_all(PARSE, &plan.parse_puts)?;
    let (sentence_vectors, sentence_damaged) = if chunk.strategy == "semantic" {
        sentence_vectors(&plan.changed, cache, embedder, provider, &model)?
    } else {
        (HashMap::new(), 0)
    };
    let chunked = {
        let token_measure = TokenMeasure(&*embedder);
        let measure: &dyn Measure = if chunk.unit == "tokens" {
            &token_measure
        } else {
            &Chars
        };
        let cut = Cut {
            model: Some(&token_measure),
            ..cut_for(chunk, measure)?
        };
        chunk_changed(&plan.changed, stages.chunker, &cut, &sentence_vectors)?
    };
    let vectors = embed_missing(
        store,
        embedder,
        cache,
        provider,
        &chunked.passages,
        &model,
        progress,
    )?;
    store.apply(&plan.commit(chunked, &model, &chunking))?;
    store.meta_set(PARSE_COMMANDS_KEY, &state)?;
    Ok(SyncReport {
        files_read: plan.indexed,
        passages: store.counts()?.passages,
        embedded: vectors.embedded,
        changed: plan.changed.len(),
        added: plan.added,
        removed: plan.removed.len(),
        skipped,
        rebuilt: false,
        damaged: plan.damaged + vectors.damaged + sentence_damaged,
    })
}

/// The sentence vectors of each file, by path, in the order of the sentences.
pub(super) type SentenceVectors = HashMap<String, Vec<Vec<f32>>>;

/// The sentence vectors `semantic` cuts each changed file with, by file path. A vector comes
/// from the cache when it is there; the rest are embedded and cached. They are not written to
/// the index: they serve the cut only.
fn sentence_vectors(
    changed: &[(FileRecord, Option<Content>)],
    cache: &mut Cache,
    embedder: &mut dyn Embedder,
    provider: &str,
    model: &str,
) -> Result<(SentenceVectors, usize)> {
    let mut files: Vec<(&str, Vec<String>)> = Vec::new();
    for (record, content) in changed {
        if let Some(Content::Text { markdown, text, .. }) = content {
            files.push((
                record.path.as_str(),
                chunk::sentence_texts(text, *markdown)?,
            ));
        }
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    for (_, texts) in &files {
        for text in texts {
            let hash = index::sha256_hex(text.as_bytes());
            if seen.insert(hash.clone()) {
                wanted.push((hash, text.clone()));
            }
        }
    }
    let borrowed: Vec<(&str, &str)> = wanted
        .iter()
        .map(|(hash, text)| (hash.as_str(), text.as_str()))
        .collect();
    let dimensions = embedder.dimensions();
    let (found, missing, damaged) = split_cached(cache, &borrowed, provider, model, dimensions)?;
    let mut vectors: HashMap<String, Vec<f32>> = found.into_iter().collect();
    for batch in missing.chunks(embedder.batch_size()) {
        let texts: Vec<&str> = batch.iter().map(|(_, text)| *text).collect();
        let made = embedder.embed_passages(&texts)?;
        if made.len() != batch.len() {
            return Err(Error::Internal(format!(
                "the model returned {} vectors for {} sentences",
                made.len(),
                batch.len()
            )));
        }
        let entries: Vec<(String, Vec<u8>)> = batch
            .iter()
            .zip(&made)
            .map(|((hash, _), vector)| {
                (
                    cache::vector_key(hash, provider, model, dimensions),
                    vectors::encode(vector),
                )
            })
            .collect();
        cache.put_all(VECTOR, &entries)?;
        for ((hash, _), vector) in batch.iter().zip(made) {
            vectors.insert((*hash).to_owned(), vector);
        }
    }
    let per_file: SentenceVectors = files
        .into_iter()
        .map(|(path, texts)| {
            let list = texts
                .iter()
                .map(|text| {
                    vectors
                        .get(&index::sha256_hex(text.as_bytes()))
                        .cloned()
                        .ok_or_else(|| Error::Internal("a sentence has no vector".to_owned()))
                })
                .collect::<Result<Vec<Vec<f32>>>>()?;
            Ok((path.to_owned(), list))
        })
        .collect::<Result<SentenceVectors>>()?;
    Ok((per_file, damaged))
}

/// What a sync found, file by file, before anything is written.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Files to re-chunk: new, edited, or the whole folder after a model change. The content
    /// is `None` when the file was read and skipped (empty, not UTF-8, scanned, encrypted).
    pub(crate) changed: Vec<(FileRecord, Option<Content>)>,
    /// Files with the same content whose size or time changed: only the record is written.
    pub(crate) refreshed: Vec<FileRecord>,
    /// Files that were indexed and are gone or no longer part of the collection.
    pub(crate) removed: Vec<String>,
    /// Files that are indexed after this sync.
    pub(crate) indexed: usize,
    /// Files read for the first time: no record of them was in the index.
    pub(crate) added: usize,
    /// Parsed text to write to the cache: the key and the encoded content of each parsed file.
    pub(crate) parse_puts: Vec<(String, Vec<u8>)>,
    /// Files whose parsed text was found in the cache.
    pub(crate) parse_hits: usize,
    /// Cache entries found damaged while planning.
    pub(crate) damaged: usize,
}

impl Plan {
    fn commit(&self, chunked: Chunked, model: &str, chunking: &str) -> Commit {
        let drop_files = self
            .removed
            .iter()
            .cloned()
            .chain(self.changed.iter().map(|(record, _)| record.path.clone()))
            .collect();
        let files = self
            .changed
            .iter()
            .map(|(record, content)| FileRecord {
                fields_ok: fields_of(content).0,
                ..record.clone()
            })
            .chain(self.refreshed.iter().cloned())
            .collect();
        let fields = self
            .changed
            .iter()
            .map(|(record, content)| (record.path.clone(), fields_of(content).1))
            .collect();
        Commit {
            drop_files,
            passages: chunked.passages,
            parents: chunked.parents,
            files,
            fields,
            model: model.to_owned(),
            chunking: chunking.to_owned(),
        }
    }
}

/// Compares the folder with the index. Only files whose size or time differ from the
/// record are read; of those, a file whose content hash is unchanged is only refreshed.
pub(crate) fn decide(
    stages: &Stages,
    items: &[Item],
    stored: &HashMap<String, FileRecord>,
    rebuild: bool,
    cache: &Cache,
    skipped: &mut Vec<(String, String)>,
) -> Result<Plan> {
    let present: HashSet<&str> = items.iter().map(|item| item.rel.as_str()).collect();
    let mut plan = Plan {
        removed: stored
            .keys()
            .filter(|path| !present.contains(path.as_str()))
            .cloned()
            .collect(),
        ..Plan::default()
    };
    plan.removed.sort();
    for item in items {
        let row = stored.get(&item.rel);
        match row {
            Some(row) if !rebuild && same_stat(row, item) => {
                if let Some(reason) = &row.skipped {
                    skipped.push((item.rel.clone(), reason.clone()));
                } else {
                    plan.indexed += 1;
                }
            }
            _ => {
                if row.is_none() {
                    plan.added += 1;
                }
                read_item(stages, item, row, rebuild, cache, &mut plan, skipped)?
            }
        }
    }
    Ok(plan)
}

/// Whether the record was made from an item with this size and change mark.
pub(crate) fn same_stat(row: &FileRecord, item: &Item) -> bool {
    row.size == item.size && item.mark == row.mtime_ns.to_string()
}

/// Reads one item whose metadata differs from its record and sorts it into the plan. An item
/// whose content hash is the same as its record, and that was indexed, is not parsed again.
fn read_item(
    stages: &Stages,
    item: &Item,
    row: Option<&FileRecord>,
    rebuild: bool,
    cache: &Cache,
    plan: &mut Plan,
    skipped: &mut Vec<(String, String)>,
) -> Result<()> {
    let bytes = match stages.source.read(&item.rel) {
        Ok(bytes) => bytes,
        Err(err) => {
            let reason = format!("unreadable: {}", reason_of(&err));
            skipped.push((item.rel.clone(), reason.clone()));
            plan.changed
                .push((record_for(item, String::new(), Some(reason)), None));
            return Ok(());
        }
    };
    let hash = index::sha256_hex(&bytes);
    // A record whose YAML block was unreadable, or that predates the fields, is read again.
    let same_content =
        row.is_some_and(|row| row.sha256 == hash && row.skipped.is_none() && row.fields_ok);
    if same_content && !rebuild {
        plan.refreshed.push(record_for(item, hash, None));
        plan.indexed += 1;
        return Ok(());
    }
    let key = cache::parse_key(
        &hash,
        &stages.parser.settings(&item.rel),
        stages.parser.version(&item.rel),
    );
    if let Some(content) = cached_content(cache, &key, plan)? {
        plan.changed
            .push((record_for(item, hash, None), Some(content)));
        plan.parse_hits += 1;
        plan.indexed += 1;
        return Ok(());
    }
    match stages.parser.parse(&item.rel, &bytes) {
        Err(reason) => {
            skipped.push((item.rel.clone(), reason.clone()));
            plan.changed
                .push((record_for(item, hash, Some(reason)), None));
        }
        Ok(content) => {
            if let Ok(value) = serde_json::to_vec(&content) {
                plan.parse_puts.push((key, value));
            }
            plan.changed
                .push((record_for(item, hash, None), Some(content)));
            plan.indexed += 1;
        }
    }
    Ok(())
}

/// The parsed text stored under `key`. A damaged entry, or one that no longer decodes, is
/// counted in the plan and gives `None`, so the file is parsed again.
fn cached_content(cache: &Cache, key: &str, plan: &mut Plan) -> Result<Option<Content>> {
    match cache.get(PARSE, key)? {
        Lookup::Hit(bytes) => match serde_json::from_slice(&bytes) {
            Ok(content) => Ok(Some(content)),
            Err(_) => {
                plan.damaged += 1;
                Ok(None)
            }
        },
        Lookup::Damaged => {
            plan.damaged += 1;
            Ok(None)
        }
        Lookup::Miss => Ok(None),
    }
}

/// The text of a source error as a reason: the operating system's message for a file.
fn reason_of(err: &Error) -> String {
    match err {
        Error::Io { source, .. } => source.to_string(),
        other => other.to_string(),
    }
}

fn record_for(item: &Item, sha256: String, skipped: Option<String>) -> FileRecord {
    FileRecord {
        path: item.rel.clone(),
        size: item.size,
        // The index keeps the change mark as a number; a mark that is not one is stored as
        // zero, so the file is read again on the next sync and its hash decides.
        mtime_ns: item.mark.parse().unwrap_or(0),
        sha256,
        skipped,
        fields_ok: true,
    }
}

/// Whether a file's fields could be read, and the fields. A file that was not parsed has none,
/// and no block to misread.
fn fields_of(content: &Option<Content>) -> (bool, Vec<Field>) {
    match content {
        Some(Content::Text {
            fields, fields_ok, ..
        }) => (*fields_ok, fields.clone()),
        _ => (true, Vec::new()),
    }
}

/// What embedding a sync's passages took: vectors computed, and cache entries found damaged.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Embeds {
    pub(crate) embedded: usize,
    pub(crate) damaged: usize,
}

/// Gives every passage text a vector for `model`. A vector already in the index is kept; one in
/// the cache is copied in without the model; the rest are embedded, a batch at a time, and each
/// batch is stored in the index and the cache before the next one starts.
fn embed_missing(
    store: &mut dyn Store,
    embedder: &mut dyn Embedder,
    cache: &mut Cache,
    provider: &str,
    passages: &[(Entry, String)],
    model: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<Embeds> {
    let embedded: Vec<String> = passages.iter().map(|(e, _)| e.embedded_text()).collect();
    let wanted = unique_texts(passages, &embedded, &store.cached_hashes(model)?);
    let dimensions = embedder.dimensions();
    let (found, missing, damaged) = split_cached(cache, &wanted, provider, model, dimensions)?;
    let items: Vec<(&str, &[f32])> = found
        .iter()
        .map(|(hash, vector)| (hash.as_str(), vector.as_slice()))
        .collect();
    store.store_vectors(model, &items)?;
    embed_batches(store, embedder, cache, provider, &missing, model, progress)?;
    Ok(Embeds {
        embedded: missing.len(),
        damaged,
    })
}

/// The distinct passage texts not yet in the index for `model`, as (hash, text).
fn unique_texts<'a>(
    passages: &'a [(Entry, String)],
    embedded: &'a [String],
    cached: &HashSet<String>,
) -> Vec<(&'a str, &'a str)> {
    let mut queued = HashSet::new();
    passages
        .iter()
        .zip(embedded)
        .filter(|((_, hash), _)| !cached.contains(hash) && queued.insert(hash.as_str()))
        .map(|((_, hash), text)| (hash.as_str(), text.as_str()))
        .collect()
}

/// The result of [`split_cached`]: the vectors found, the texts still to embed, and the damaged count.
type Split<'a> = (Vec<(String, Vec<f32>)>, Vec<(&'a str, &'a str)>, usize);

/// Splits the texts into the vectors the cache holds (with their hashes) and the texts that
/// must be embedded, and counts the damaged entries found on the way.
fn split_cached<'a>(
    cache: &Cache,
    wanted: &[(&'a str, &'a str)],
    provider: &str,
    model: &str,
    dimensions: usize,
) -> Result<Split<'a>> {
    let mut found = Vec::new();
    let mut missing = Vec::new();
    let mut damaged = 0;
    for &(hash, text) in wanted {
        let key = cache::vector_key(hash, provider, model, dimensions);
        let vector = match cache.get(VECTOR, &key)? {
            Lookup::Hit(bytes) => vectors::decode(&bytes, dimensions),
            Lookup::Damaged => {
                damaged += 1;
                None
            }
            Lookup::Miss => None,
        };
        match vector {
            Some(vector) => found.push((hash.to_owned(), vector)),
            None => missing.push((hash, text)),
        }
    }
    Ok((found, missing, damaged))
}

fn embed_batches(
    store: &mut dyn Store,
    embedder: &mut dyn Embedder,
    cache: &mut Cache,
    provider: &str,
    missing: &[(&str, &str)],
    model: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let total = missing.len();
    let started = Instant::now();
    let dimensions = embedder.dimensions();
    let mut done = 0;
    for batch in missing.chunks(embedder.batch_size()) {
        let texts: Vec<&str> = batch.iter().map(|(_, text)| *text).collect();
        let vectors = embedder.embed_passages(&texts)?;
        if vectors.len() != batch.len() {
            return Err(Error::Internal(format!(
                "the model returned {} vectors for {} passages",
                vectors.len(),
                batch.len()
            )));
        }
        let items: Vec<(&str, &[f32])> = batch
            .iter()
            .zip(&vectors)
            .map(|((hash, _), vector)| (*hash, vector.as_slice()))
            .collect();
        store.store_vectors(model, &items)?;
        let entries: Vec<(String, Vec<u8>)> = items
            .iter()
            .map(|(hash, vector)| {
                (
                    cache::vector_key(hash, provider, model, dimensions),
                    vectors::encode(vector),
                )
            })
            .collect();
        cache.put_all(VECTOR, &entries)?;
        done += batch.len();
        progress(Progress::Embed {
            done,
            total,
            eta_secs: eta(started.elapsed(), done, total),
        });
    }
    Ok(())
}

/// Seconds left, estimated from the average time per passage so far.
#[must_use]
pub fn eta(elapsed: Duration, done: usize, total: usize) -> Option<u64> {
    if done == 0 || done > total {
        return None;
    }
    // Milliseconds per passage so far, times the passages left, rounded to whole seconds.
    let left = u128::try_from(total - done).ok()?;
    let done = u128::try_from(done).ok()?;
    let per_second = elapsed.as_millis().checked_mul(left)?;
    let seconds = per_second
        .checked_add(done * 500)?
        .checked_div(done * 1000)?;
    u64::try_from(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eta_scales_the_average_time_per_passage() {
        assert_eq!(eta(Duration::from_secs(10), 5, 25), Some(40));
        assert_eq!(eta(Duration::from_secs(10), 0, 25), None);
        assert_eq!(eta(Duration::from_secs(10), 25, 25), Some(0));
    }
}
