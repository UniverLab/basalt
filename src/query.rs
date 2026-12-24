//! `query`: word, meaning or hybrid search over the index, with the JSON contract for agents.

use std::path::Path;
use std::str::FromStr;

use serde_json::{json, Value};

use crate::config;
use crate::embed::Embedder;
use crate::error::{Error, Result};
use crate::fuse::{rrf, RRF_K};
use crate::index::{Entry, Index};

/// Version of the `--json` document. Bump it only when the shape changes.
pub const JSON_VERSION: u64 = 3;

/// How many passages each search contributes to the fused ranking.
const CANDIDATES: usize = 50;

/// Which searches a query runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Passages that contain the words.
    Words,
    /// Passages whose meaning is near the query.
    Meaning,
    /// Both, merged with reciprocal rank fusion. The default.
    Hybrid,
}

impl Mode {
    /// Name used on the command line and in the JSON output.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Words => "words",
            Self::Meaning => "meaning",
            Self::Hybrid => "hybrid",
        }
    }
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        match text {
            "words" => Ok(Self::Words),
            "meaning" => Ok(Self::Meaning),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(format!(
                "{other} is not a mode; use words, meaning or hybrid"
            )),
        }
    }
}

/// 1-based rank of a passage in each search, when that search found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranks {
    pub words: Option<usize>,
    pub meaning: Option<usize>,
}

/// A passage that matched a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub entry: Entry,
    /// The search that ranked it: `words`, `meaning`, or `hybrid` when both did.
    pub found_by: Mode,
    pub ranks: Ranks,
    /// Fused score; higher is better.
    pub score: f64,
}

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
    let expression = match_expression(text).ok_or(Error::EmptyQuery)?;
    let index = Index::open_existing(root)?;
    let words: Vec<i64> = if mode == Mode::Meaning {
        Vec::new()
    } else {
        index
            .search(&expression, CANDIDATES)?
            .iter()
            .map(|f| f.id)
            .collect()
    };
    let meaning = if mode == Mode::Words {
        Vec::new()
    } else {
        verify_model(root)?;
        let embedder = embedder.ok_or_else(|| {
            Error::Model("this search needs the embedding model, which was not loaded".to_owned())
        })?;
        let vector = embedder.embed_query(text)?;
        index.nearest(&vector, CANDIDATES)?
    };
    let lists = match mode {
        Mode::Words => vec![words.clone()],
        Mode::Meaning => vec![meaning.clone()],
        Mode::Hybrid => vec![words.clone(), meaning.clone()],
    };
    let fused: Vec<_> = rrf(&lists, RRF_K).into_iter().take(limit).collect();
    let ids: Vec<i64> = fused.iter().map(|f| f.id).collect();
    let found = index.passages(&ids)?;
    Ok(found
        .into_iter()
        .zip(&fused)
        .map(|(found, fused)| {
            let ranks = Ranks {
                words: rank_of(&words, found.id),
                meaning: rank_of(&meaning, found.id),
            };
            Hit {
                entry: found.entry,
                found_by: found_by(mode, ranks),
                ranks,
                score: fused.score,
            }
        })
        .collect())
}

/// Fails with `ModelMismatch` when the index was not built with the model `basalt.toml` names.
pub fn verify_model(root: &Path) -> Result<()> {
    let configured = config::load(root)?.model;
    let stored = Index::open_existing(root)?.stored_model()?;
    if stored.as_deref() == Some(configured.as_str()) {
        Ok(())
    } else {
        Err(Error::ModelMismatch { stored, configured })
    }
}

/// Turns free text into an FTS5 expression: each word is a quoted term, all must match.
/// The tokenizer folds case and accents, so `calibracion` also matches `calibración`.
#[must_use]
pub fn match_expression(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split_whitespace()
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn rank_of(list: &[i64], id: i64) -> Option<usize> {
    list.iter().position(|item| *item == id).map(|p| p + 1)
}

fn found_by(mode: Mode, ranks: Ranks) -> Mode {
    match mode {
        Mode::Hybrid => match (ranks.words, ranks.meaning) {
            (Some(_), Some(_)) => Mode::Hybrid,
            (None, _) => Mode::Meaning,
            _ => Mode::Words,
        },
        other => other,
    }
}

/// The `--json` document for a successful query. `pending` is the number of changed
/// files that are not in the index yet; it is zero after a sync.
#[must_use]
pub fn to_json(text: &str, mode: Mode, hits: &[Hit], pending: usize) -> Value {
    json!({
        "version": JSON_VERSION,
        "query": text,
        "mode": mode.name(),
        "pending_files": pending,
        "results": hits.iter().map(hit_json).collect::<Vec<_>>(),
    })
}

/// The `--json` document for a failed command.
#[must_use]
pub fn error_json(err: &Error) -> Value {
    json!({
        "version": JSON_VERSION,
        "error": { "code": err.code(), "message": err.to_string() },
    })
}

fn hit_json(hit: &Hit) -> Value {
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
    fn the_json_document_carries_the_pending_file_count() {
        let value = to_json("gearbox", Mode::Words, &[], 3);
        assert_eq!(value["version"], JSON_VERSION);
        assert_eq!(value["pending_files"], 3);
        assert_eq!(value["results"], serde_json::json!([]));
    }

    #[test]
    fn modes_parse_by_name() {
        assert_eq!("meaning".parse::<Mode>(), Ok(Mode::Meaning));
        assert!("both".parse::<Mode>().is_err());
    }
}
