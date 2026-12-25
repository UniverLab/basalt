//! `query`: word, meaning or hybrid search over the index, with the JSON contract for agents.

use std::path::Path;

use serde_json::{json, Value};

use crate::config;
use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::init::state_dir;
use crate::pipeline;

pub use crate::contract::{Hit, Mode, Ranks};
pub use crate::index::match_expression;

/// Version of the `--json` document. Bump it only when the shape changes.
pub const JSON_VERSION: u64 = 4;

/// Passages for `text`, best first, at most `limit`.
///
/// `embedder` is needed for `Meaning` and `Hybrid`; `Words` never touches it.
/// For those two, a stored model that differs from `basalt.toml` is refused.
pub fn query(
    root: &Path,
    text: &str,
    mode: Mode,
    limit: usize,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Vec<Hit>> {
    query_in(root, None, text, mode, limit, embedder)
}

/// Like [`query`], searching the index of the environment `env`.
pub fn query_in(
    root: &Path,
    env: Option<&str>,
    text: &str,
    mode: Mode,
    limit: usize,
    embedder: Option<&mut dyn Embedder>,
) -> Result<Vec<Hit>> {
    if match_expression(text).is_none() {
        return Err(Error::EmptyQuery);
    }
    let state = state_dir(root, env);
    let store = pipeline::open_existing(&state)?;
    let config = config::load_env(root, env)?;
    let vector = if mode == Mode::Words {
        None
    } else {
        verify_model_in(&config.embed, &state)?;
        let embedder = embedder.ok_or_else(|| {
            Error::Model("this search needs the embedding model, which was not loaded".to_owned())
        })?;
        Some(embedder.embed_query(text)?)
    };
    pipeline::retriever_with_alpha(config.retrieve.alpha).retrieve(
        store.as_ref(),
        text,
        vector.as_deref(),
        mode,
        limit,
    )
}

/// Fails with `ModelMismatch` when the index was not built with the model `basalt.toml` names.
pub fn verify_model(root: &Path) -> Result<()> {
    verify_model_in(&config::load(root)?.embed, &state_dir(root, None))
}

/// Like [`verify_model`], for the index in `state`, with the `[embed]` section `embed`.
pub fn verify_model_in(embed: &config::Embed, state: &Path) -> Result<()> {
    let configured = embed.model.clone();
    let stored = pipeline::stored_model(state)?;
    if stored.as_deref() == Some(configured.as_str()) {
        Ok(())
    } else {
        Err(Error::ModelMismatch { stored, configured })
    }
}

pub fn error_json(err: &Error) -> Value {
    json!({
        "version": JSON_VERSION,
        "error": { "code": err.code(), "message": err.to_string() },
    })
}

/// One result of the `--json` document, without the collection that holds it.
#[must_use]
pub fn hit_json(hit: &Hit) -> Value {
    let passage = &hit.entry.passage;
    // A PDF passage has pages instead of lines, so its line numbers are null.
    let lines = passage.page_start.is_none();
    json!({
        "file": hit.entry.file,
        "heading_path": passage.heading_path,
        "start_line": lines.then_some(passage.start_line),
        "end_line": lines.then_some(passage.end_line),
        "page_start": passage.page_start,
        "page_end": passage.page_end,
        "text": passage.text,
        "found_by": hit.found_by.name(),
        "ranks": { "words": hit.ranks.words, "meaning": hit.ranks.meaning },
        "score": hit.score,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retrieve::found_by;

    #[test]
    fn words_are_quoted_and_quotes_doubled() {
        assert_eq!(
            match_expression("  calibracion  say\"hi "),
            Some("\"calibracion\" \"say\"\"hi\"".to_owned())
        );
        assert_eq!(match_expression(" \t "), None);
    }

    #[test]
    fn hybrid_hits_say_which_search_found_them() {
        let both = Ranks {
            words: Some(1),
            meaning: Some(3),
        };
        let only_meaning = Ranks {
            words: None,
            meaning: Some(2),
        };
        assert_eq!(found_by(Mode::Hybrid, both), Mode::Hybrid);
        assert_eq!(found_by(Mode::Hybrid, only_meaning), Mode::Meaning);
        assert_eq!(found_by(Mode::Words, both), Mode::Words);
    }

    #[test]
    fn the_error_json_carries_the_version_and_the_code() {
        // The search document is built by `multi::to_json`, which sets `pending_files`
        // (pinned there). This test owns the version and the error shape.
        assert_eq!(JSON_VERSION, 4);
        let value = error_json(&Error::EmptyQuery);
        assert_eq!(value["version"], JSON_VERSION);
        assert_eq!(value["error"]["code"], "empty_query");
    }

    #[test]
    fn modes_parse_by_name() {
        assert_eq!("meaning".parse::<Mode>(), Ok(Mode::Meaning));
        assert!("both".parse::<Mode>().is_err());
    }
}
