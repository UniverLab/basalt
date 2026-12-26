//! The plan of a sync: what each changed file became, and the parse entries to store. Pure
//! apart from reads of the source and the parse cache.

use std::collections::{HashMap, HashSet};

use super::chunking::Chunked;
use super::Stages;
use crate::cache::{self, Cache, Lookup, PARSE};
use crate::contract::{Commit, Content, FileRecord, Item};
use crate::error::{Error, Result};
use crate::frontmatter::Field;
use crate::index;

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
    pub(super) fn commit(&self, chunked: Chunked, model: &str, chunking: &str) -> Commit {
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
    row.size == item.size && !item.mark.is_empty() && mark_number(&item.mark) == row.mtime_ns
}

/// The change mark as the index keeps it. A local mark is the modification time, a number
/// that is kept as it is; any other mark (an ETag, an MD5, a Drive time) is hashed to one.
/// A collision would at worst read a file again, never skip a changed one for long.
pub(crate) fn mark_number(mark: &str) -> i64 {
    mark.parse().unwrap_or_else(|_| {
        let hash = mark.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        i64::try_from(hash >> 1).unwrap_or_default()
    })
}

/// Reads one item whose metadata differs from its record and sorts it into the plan. An item
/// whose content hash is the same as its record, and that was indexed, is not parsed again.
pub(super) fn read_item(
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
pub(super) fn cached_content(cache: &Cache, key: &str, plan: &mut Plan) -> Result<Option<Content>> {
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
pub(super) fn reason_of(err: &Error) -> String {
    match err {
        Error::Io { source, .. } => source.to_string(),
        other => other.to_string(),
    }
}

pub(super) fn record_for(item: &Item, sha256: String, skipped: Option<String>) -> FileRecord {
    FileRecord {
        path: item.rel.clone(),
        size: item.size,
        // The index keeps the change mark as a number (see `mark_number`).
        mtime_ns: mark_number(&item.mark),
        sha256,
        skipped,
        fields_ok: true,
    }
}

/// Whether a file's fields could be read, and the fields. A file that was not parsed has none,
/// and no block to misread.
pub(super) fn fields_of(content: &Option<Content>) -> (bool, Vec<Field>) {
    match content {
        Some(Content::Text {
            fields, fields_ok, ..
        }) => (*fields_ok, fields.clone()),
        _ => (true, Vec::new()),
    }
}
