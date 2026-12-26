//! `sync --dry-run`: what a sync would reuse and what it would compute. It runs the same
//! planning as a sync, reads the cache and the index, and writes nothing: no index, no cache,
//! no model call, no download. Tokens are counted with the tokenizer of the embedding model
//! when that file is already on disk; otherwise the characters are given and the tokens are
//! known after the first sync.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tokenizers::Tokenizer;

use crate::cache::{self, Cache, Lookup, VECTOR};
use crate::chunk::{cut_for, Chars};
use crate::config;
use crate::consent;
use crate::contract::{FileRecord, CHUNKING_KEY, DIMENSIONS_KEY, MODEL_KEY};
use crate::embed::fetch::models_dir;
use crate::embed::{self, DIMENSIONS};
use crate::error::{Error, Result};
use crate::index::index_file;
use crate::init::state_dir;
use crate::pipeline;
use crate::sync::{self, Stages};
use crate::vectors;

/// What a sync would do. Passages are counted once per distinct text, since a text is embedded
/// once however many times it occurs.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// Files that keep their passages and vectors.
    pub files_reused: usize,
    /// Files that would be read, split and embedded.
    pub files_new: usize,
    /// Distinct passage texts whose vector is already in the index or the cache.
    pub passages_reused: usize,
    /// Distinct passage texts that would be embedded.
    pub passages_new: usize,
    /// Token count of the passage.
    pub tokens: Tokens,
    /// Whether the texts would leave the machine: a remote `[embed] provider`.
    pub remote: bool,
    /// The price of `[embed] price_per_million_tokens`, when set.
    pub price_per_million: Option<f64>,
}

/// The tokens a sync would embed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tokens {
    /// Counted with the tokenizer of the embedding model, as the model sees the text.
    Counted(usize),
    /// A remote service's tokens, estimated as one token per four characters.
    Estimated(usize),
    /// The tokenizer is not on disk, so the count is unknown; the characters to embed are given.
    Unknown {
        /// Characters to embed.
        chars: usize,
    },
}

/// The preview of the collection at `root`, for the environment `env`.
pub fn preview(root: &Path, env: Option<&str>) -> Result<Preview> {
    let config = config::load_env(root, env)?;
    let state = state_dir(root, env);
    let store = if index_file(&state).is_file() || config.store.is_shared() {
        Some(pipeline::open_collection_store(root, env)?)
    } else {
        None
    };
    let model = embed::identity(&config.embed)?;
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
    let remote = config.embed.provider != "onnx";
    let stored_dims = match &store {
        Some(store) => store
            .meta_get(DIMENSIONS_KEY)?
            .and_then(|text| text.parse::<usize>().ok()),
        None => None,
    };
    let dims = embed::known_dimensions(&config.embed)
        .or(stored_dims)
        .unwrap_or(DIMENSIONS);
    let in_index = match &store {
        Some(store) => store.cached_hashes(&model)?,
        None => HashSet::new(),
    };
    let cache = Cache::open_read_only(root)?;
    let runner = pipeline::pdf_runner()?;
    let source = pipeline::source(root, &config.source)?;
    let parser = pipeline::parser(root, &runner);
    let chunker = pipeline::chunker();
    let stages = Stages {
        source: source.as_ref(),
        parser: parser.as_ref(),
        chunker: chunker.as_ref(),
        guard_empty: false,
        allow_empty: false,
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
            || has_cached_vector(&cache, hash, &config.embed.provider, &model, dims)?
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
        tokens: tokens_of(&new_texts, remote, &model_tokens(&config.embed)?)?,
        remote,
        price_per_million: config.embed.price_per_million_tokens,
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

fn has_cached_vector(
    cache: &Cache,
    hash: &str,
    provider: &str,
    model: &str,
    dims: usize,
) -> Result<bool> {
    let key = cache::vector_key(hash, provider, model, dims);
    Ok(match cache.get(VECTOR, &key)? {
        Lookup::Hit(bytes) => vectors::decode(&bytes, dims).is_some(),
        Lookup::Damaged | Lookup::Miss => false,
    })
}

/// The tokenizer file of the model `embed` names (when one is known) and its token limit.
fn model_tokens(embed: &config::Embed) -> Result<ModelTokens> {
    if let Some(own) = embed.local.get(&embed.model) {
        let path = own.dir.join(embed::local::TOKENIZER_FILE);
        return Ok(ModelTokens {
            tokenizer: Some(path),
            prefix: own.passage_prefix.clone(),
            max_tokens: own.max_tokens,
        });
    }
    let Some(entry) = embed::catalogue::find(&embed.model) else {
        return Ok(ModelTokens {
            tokenizer: None,
            prefix: String::new(),
            max_tokens: embed::DEFAULT_MAX_TOKENS,
        });
    };
    let dir = models_dir(&embed::default_home()?);
    Ok(ModelTokens {
        tokenizer: Some(dir.join(entry.tokenizer.file)),
        prefix: entry.passage_prefix.to_owned(),
        max_tokens: entry.max_tokens,
    })
}

/// What counting the tokens of a model needs.
struct ModelTokens {
    /// The tokenizer file, or `None` when no model is known.
    tokenizer: Option<PathBuf>,
    /// Text the model puts before each passage.
    prefix: String,
    /// Longest input in tokens.
    max_tokens: usize,
}

/// Tokens of the texts as the model reads them, or the characters when no tokenizer is on disk.
/// A remote service's count is an estimate from the characters.
fn tokens_of(texts: &[&str], remote: bool, model: &ModelTokens) -> Result<Tokens> {
    if remote {
        let chars: usize = texts.iter().map(|text| text.chars().count()).sum();
        return Ok(Tokens::Estimated(chars.div_ceil(4)));
    }
    let prefixed: Vec<String> = texts
        .iter()
        .map(|text| format!("{}{text}", model.prefix))
        .collect();
    let path = match &model.tokenizer {
        Some(path) if path.is_file() => path,
        _ => {
            let chars = prefixed.iter().map(|text| text.chars().count()).sum();
            return Ok(Tokens::Unknown { chars });
        }
    };
    let tokenizer = Tokenizer::from_file(path)
        .map_err(|err| Error::Model(format!("cannot read the tokenizer: {err}")))?;
    let mut total = 0;
    for text in &prefixed {
        let encoding = tokenizer
            .encode(text.as_str(), true)
            .map_err(|err| Error::Model(format!("cannot tokenize a passage: {err}")))?;
        total += encoding.get_ids().len().min(model.max_tokens);
    }
    Ok(Tokens::Counted(total))
}

impl Tokens {
    /// The number of tokens, estimated when no tokenizer is known (one per four characters).
    #[must_use]
    pub fn count(&self) -> usize {
        match self {
            Tokens::Counted(count) | Tokens::Estimated(count) => *count,
            Tokens::Unknown { chars } => chars.div_ceil(4),
        }
    }
}

/// The preview as the `--json` document. `tokens_estimated` is true for a remote service, and
/// `cost_usd` is null when no price is set.
#[must_use]
pub fn to_json(preview: &Preview) -> Value {
    let tokens = match preview.tokens {
        Tokens::Counted(count) => json!({ "count": count, "exact": true, "chars": null }),
        Tokens::Estimated(count) => json!({ "count": count, "exact": false, "chars": null }),
        Tokens::Unknown { chars } => json!({ "count": null, "exact": false, "chars": chars }),
    };
    let cost = consent::cost_usd(preview.tokens.count(), preview.price_per_million);
    json!({
        "dry_run": true,
        "files": { "reused": preview.files_reused, "new": preview.files_new },
        "passages": { "reused": preview.passages_reused, "new": preview.passages_new },
        "tokens_to_embed": tokens,
        "tokens": preview.tokens.count(),
        "tokens_estimated": preview.remote || !matches!(preview.tokens, Tokens::Counted(_)),
        "cost_usd": cost,
    })
}

/// The preview as the lines the command prints. Nothing is written.
#[must_use]
pub fn describe(preview: &Preview) -> String {
    let tokens = match preview.tokens {
        Tokens::Counted(count) => format!("{count} tokens to embed"),
        Tokens::Estimated(count) => format!("about {count} tokens to embed (estimated)"),
        Tokens::Unknown { chars } => {
            format!("{chars} characters to embed; the tokens are known after the first sync")
        }
    };
    let cost = if preview.remote {
        format!(
            "\n{}.",
            consent::cost_text(preview.tokens.count(), preview.price_per_million)
        )
    } else {
        String::new()
    };
    format!(
        "Dry run: nothing was changed and no model was called.\n\
         Files: {} reused, {} new.\n\
         Passages: {} reused, {} new.\n\
         {tokens}.{cost}\n",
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
            remote: false,
            price_per_million: None,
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
