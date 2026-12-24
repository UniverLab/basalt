//! `query`: word search over the index, with the JSON contract for agents.

use std::path::Path;

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::index::{Entry, Index};

/// A passage that matched a query.
pub type Hit = Entry;

/// Version of the `--json` document. Bump it only when the shape changes.
pub const JSON_VERSION: u64 = 1;

/// Passages that contain the words of `text`, best match first, at most `limit`.
pub fn query(root: &Path, text: &str, limit: usize) -> Result<Vec<Hit>> {
    let expression = match_expression(text).ok_or(Error::EmptyQuery)?;
    Index::open_existing(root)?.search(&expression, limit)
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

/// The `--json` document for a successful query.
#[must_use]
pub fn to_json(text: &str, hits: &[Hit]) -> Value {
    json!({
        "version": JSON_VERSION,
        "query": text,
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
    json!({
        "file": hit.file,
        "heading_path": hit.passage.heading_path,
        "start_line": hit.passage.start_line,
        "end_line": hit.passage.end_line,
        "text": hit.passage.text,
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
}
