//! The HTTP side of the Qdrant store: the one trait the store sends requests through, and how an
//! answer's status and words become errors. The API key is passed to the transport and never
//! appears in what this module returns.

use serde_json::Value;

use crate::error::{Error, Result};

/// The HTTP verbs the store uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// HTTP GET.
    Get,
    /// HTTP PUT.
    Put,
    /// HTTP POST.
    Post,
    /// HTTP DELETE.
    Delete,
}

/// Sends one JSON request. `url` is the whole address of the request, with its query. The
/// implementation sends `api_key`, when given, as the `api-key` header; the answer is the status
/// and the body (`Value::Null` when there is none).
pub trait Transport {
    /// Sends one request and returns the status and the body.
    fn send(
        &self,
        verb: Verb,
        url: &str,
        api_key: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Value)>;
}

/// Fails unless the status is 2xx; the error carries the server's own words and `what` was asked.
pub fn expect_ok(status: u16, body: &Value, what: &str) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    Err(store_error(format!(
        "{what} failed with HTTP {status}: {}",
        server_words(body)
    )))
}

/// The error text the server gives in `status.error`, or a plain note when it gave none.
#[must_use]
pub fn server_words(body: &Value) -> String {
    body.pointer("/status/error")
        .and_then(Value::as_str)
        .map_or_else(|| "no detail from the server".to_owned(), str::to_owned)
}

/// A store error with the message given.
#[must_use]
pub fn store_error(message: impl Into<String>) -> Error {
    Error::Store {
        message: message.into(),
    }
}
