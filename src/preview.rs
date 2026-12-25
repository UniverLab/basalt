//! `sync --dry-run`: what a sync would reuse and what it would compute. It runs the same
//! planning as a sync, reads the cache and the index, and writes nothing: no index, no cache,
//! no model call, no download. Tokens are counted with the tokenizer of the embedding model
//! when that file is already on disk; otherwise the characters are given and the tokens are
//! known after the first sync.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};
use tokenizers::Tokenizer;

use crate::cache::{self, Cache, Lookup, VECTOR};
use crate::chunk::{cut_for, Chars};
use crate::config;
use crate::contract::{FileRecord, CHUNKING_KEY, MODEL_KEY};
use crate::embed::fetch::{models_dir, TOKENIZER};
use crate::embed::onnx::MAX_TOKENS;
use crate::embed::{self, Kind, DIMENSIONS};
use crate::error::{Error, Result};
use crate::index::index_file;
use crate::init::state_dir;
use crate::pipeline;
use crate::sync::{self, Stages};
use crate::vectors;

/// What a sync would do. Passages are counted once per distinct text, since a text is embedded
/// once however many times it occurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// Files that keep their passages and vectors.
    pub files_reused: usize,
    /// Files that would be read, split and embedded.
    pub files_new: usize,
    /// Distinct passage texts whose vector is already in the index or the cache.
    pub passages_reused: usize,
    /// Distinct passage texts that would be embedded.
    pub passages_new: usize,
    pub tokens: Tokens,
}

/// The tokens a sync would embed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tokens {
    /// Counted with the tokenizer of the embedding model, as the model sees the text.
    Counted(usize),
    /// The tokenizer is not on disk, so the count is unknown; the characters to embed are given.
    Unknown { chars: usize },
}

/// The preview of the collection at `root`, for the environment `env`.
pub fn preview(root: &Path, env: Option<&str>) -> Result<Preview> {
    let config = config::load_env(root, env)?;
    let state = state_dir(root, env);
    let store = if index_file(&state).is_file() {
        Some(pipeline::open_read_only(&state)?)
    } else {
        None
    };
    let model = config.embed.model.clone();
    let chunking = config::chunking_text(&config.chunk);
    let rebuild = match &store {
        Some(store) => {
            store.meta_get(MODEL_KEY)?.as_deref() != Some(model.as_str())
                || store.meta_get(CHUNKING_KEY)?.as_deref() != Some(chunking.as_str())
        }
        None => true,
    };
    let stored: HashMap<String, FileRecord> = match &store {
        Some(store) => store
            .files()?
            .into_iter()
            .map(|record| (record.path.clone(), record))
            .collect(),
        None => HashMap::new(),
    };
    let in_index = match &store {
        Some(store) => store.cached_hashes(&model)?,
        None => HashSet::new(),
    };
    let cache = Cache::open_read_only(root)?;
    let runner = pipeline::pdf_runner()?;
    let source = pipeline::source(root, &config.source);
    let parser = pipeline::parser(root, &runner);
    let chunker = pipeline::chunker();
    let stages = Stages {
        source: source.as_ref(),
        parser: parser.as_ref(),
        chunker: chunker.as_ref(),
    };
    let listing = source.list()?;
    let mut skipped = listing.skipped;
    let plan = sync::decide(
        &stages,
        &listing.items,
        &stored,
        rebuild,
        &cache,
        &mut skipped,
    )?;
    if config.chunk.unit == "tokens" || config.chunk.strategy == "semantic" {
        return Err(Error::Config {
            path: root.join(config::CONFIG_FILE),
            message: "preview counts characters and does not load the model; with unit = \"tokens\" or strategy = \"semantic\" run sync instead".to_owned(),
        });
    }
    let cut = cut_for(&config.chunk, &Chars)?;
    let chunked = sync::chunk_changed(&plan.changed, stages.chunker, &cut, &HashMap::new())?;
    let parsed = plan.changed.iter().filter(|(_, c)| c.is_some()).count();
    let embedded: Vec<String> = chunked
        .passages
        .iter()
        .map(|(entry, _)| entry.embedded_text())
        .collect();
    let texts = distinct_texts(&chunked.passages, &embedded);
    let mut new_texts = Vec::new();
    let mut passages_reused = 0;
    for (hash, text) in texts {
        if in_index.contains(hash)
            || has_cached_vector(&cache, hash, &config.embed.provider, &model)?
        {
            passages_reused += 1;
        } else {
            new_texts.push(text);
        }
    }
    Ok(Preview {
        files_reused: plan.indexed - parsed + plan.parse_hits,
        files_new: parsed - plan.parse_hits,
        passages_reused,
        passages_new: new_texts.len(),
        tokens: tokens_of(&new_texts)?,
    })
}

/// The distinct passage texts, as (hash, text), in the order they first occur.
fn distinct_texts<'a>(
    passages: &'a [(crate::contract::Entry, String)],
    embedded: &'a [String],
) -> Vec<(&'a str, &'a str)> {
    let mut seen = HashSet::new();
    passages
        .iter()
        .zip(embedded)
        .filter(|((_, hash), _)| seen.insert(hash.as_str()))
        .map(|((_, hash), text)| (hash.as_str(), text.as_str()))
        .collect()
}

fn has_cached_vector(cache: &Cache, hash: &str, provider: &str, model: &str) -> Result<bool> {
    let key = cache::vector_key(hash, provider, model, DIMENSIONS);
    Ok(match cache.get(VECTOR, &key)? {
        Lookup::Hit(bytes) => vectors::decode(&bytes, DIMENSIONS).is_some(),
        Lookup::Damaged | Lookup::Miss => false,
    })
}

/// Tokens of the texts as the model reads them, or the characters when no tokenizer is on disk.
fn tokens_of(texts: &[&str]) -> Result<Tokens> {
    let prefixed: Vec<String> = texts
        .iter()
        .map(|text| embed::prefixed(Kind::Passage, text))
        .collect();
    let path = models_dir(&embed::default_home()?).join(TOKENIZER.file);
    if !path.is_file() {
        let chars = prefixed.iter().map(|text| text.chars().count()).sum();
        return Ok(Tokens::Unknown { chars });
    }
    let tokenizer = Tokenizer::from_file(&path)
        .map_err(|err| Error::Model(format!("cannot read the tokenizer: {err}")))?;
    let mut total = 0;
    for text in &prefixed {
        let encoding = tokenizer
            .encode(text.as_str(), true)
            .map_err(|err| Error::Model(format!("cannot tokenize a passage: {err}")))?;
        total += encoding.get_ids().len().min(MAX_TOKENS);
    }
    Ok(Tokens::Counted(total))
}

/// The preview as the `--json` document.
#[must_use]
pub fn to_json(preview: &Preview) -> Value {
    let tokens = match preview.tokens {
        Tokens::Counted(count) => json!({ "count": count, "exact": true, "chars": null }),
        Tokens::Unknown { chars } => json!({ "count": null, "exact": false, "chars": chars }),
    };
    json!({
        "dry_run": true,
        "files": { "reused": preview.files_reused, "new": preview.files_new },
        "passages": { "reused": preview.passages_reused, "new": preview.passages_new },
        "tokens_to_embed": tokens,
    })
}

/// The preview as the lines the command prints. Nothing is written.
#[must_use]
pub fn describe(preview: &Preview) -> String {
    let tokens = match preview.tokens {
        Tokens::Counted(count) => format!("{count} tokens to embed"),
        Tokens::Unknown { chars } => {
            format!("{chars} characters to embed; the tokens are known after the first sync")
        }
    };
    format!(
        "Dry run: nothing was changed and no model was called.\n\
         Files: {} reused, {} new.\n\
         Passages: {} reused, {} new.\n\
         {tokens}.\n",
        preview.files_reused, preview.files_new, preview.passages_reused, preview.passages_new
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_json_names_the_counts_and_says_when_tokens_are_unknown() {
        let known = Preview {
            files_reused: 2,
            files_new: 1,
            passages_reused: 3,
            passages_new: 4,
            tokens: Tokens::Counted(99),
        };
        let value = to_json(&known);
        assert_eq!(value["files"]["new"], 1);
        assert_eq!(value["passages"]["reused"], 3);
        assert_eq!(value["tokens_to_embed"]["count"], 99);
        assert_eq!(value["tokens_to_embed"]["exact"], true);

        let unknown = Preview {
            tokens: Tokens::Unknown { chars: 7 },
            ..known
        };
        let value = to_json(&unknown);
        assert_eq!(value["tokens_to_embed"]["count"], Value::Null);
        assert_eq!(value["tokens_to_embed"]["chars"], 7);
        assert!(describe(&unknown).contains("known after the first sync"));
    }
}
