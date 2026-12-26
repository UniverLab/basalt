//! Embedding services that answer over HTTP: OpenAI-compatible `/embeddings` and Ollama's
//! `/api/embed`. Their texts leave the machine unless the address is this machine, so the
//! `sync` command asks first (see [`crate::consent`]).
//!
//! Requests go in batches of [`BATCH`] texts. A rate limit, a timeout, a server failure or a
//! dropped connection is retried with growing waits; any other answer fails at once.

use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use super::fetch::{split_address, JsonClient, PostError, Reply};
use super::Embedder;
use crate::error::{Error, Result};

/// Address of the OpenAI service when `base_url` is not given.
pub const OPENAI_URL: &str = "https://api.openai.com/v1";
/// Address of a local Ollama when `base_url` is not given.
pub const OLLAMA_URL: &str = "http://localhost:11434";
/// Texts sent in one request.
pub const BATCH: usize = 64;
/// Waits between retries, in seconds. Five retries at most.
const WAITS: [u64; 5] = [1, 2, 4, 8, 16];
/// Longest wait, even when the server asks for more.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Which wire format the service speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    /// The OpenAI API.
    OpenAi,
    /// A local Ollama server.
    Ollama,
}

/// Whether `base_url` names this machine: `localhost`, an address in 127.0.0.0/8, or `::1`.
/// Read from the text of the address; names are not resolved.
#[must_use]
pub fn is_this_machine(base_url: &str) -> bool {
    let Some(address) = split_address(base_url) else {
        return false;
    };
    let host = address.host.as_str();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(addr)) => addr.is_loopback(),
        Ok(std::net::IpAddr::V6(addr)) => addr.is_loopback(),
        Err(_) => false,
    }
}

/// Checks the scheme of `base_url`: `http` only for this machine, `https` anywhere.
///
/// # Errors
/// Returns the reason when the address is not usable.
pub fn check_address(base_url: &str) -> std::result::Result<(), String> {
    let address =
        split_address(base_url).ok_or_else(|| format!("{base_url} is not a web address"))?;
    match address.scheme.as_str() {
        "https" => Ok(()),
        "http" if is_this_machine(base_url) => Ok(()),
        "http" => Err(format!(
            "{base_url} uses http; only an address on this machine may, anything else needs https"
        )),
        other => Err(format!("{other} is not a web address scheme")),
    }
}

/// Reads the API key from the environment variable `name`. A missing variable is an error
/// that names it; the key itself never appears in any message.
pub fn key_from_env(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(Error::Model(format!(
            "the environment variable {name} holds the API key and is not set"
        ))),
    }
}

/// Settings of a remote embedder, as read from `[embed]`.
#[derive(Clone)]
pub struct Settings {
    /// Which service to call.
    pub service: Service,
    /// Base address of the service.
    pub base_url: String,
    /// Model name the service runs.
    pub model: String,
    /// API key, if the service needs one.
    pub key: Option<String>,
    /// Vector size, if the model lets it be chosen.
    pub dimensions: Option<usize>,
}

/// Prints every field but the key, which is shown only as set or not set.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("service", &self.service)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("key", &self.key.as_ref().map(|_| "<set>"))
            .field("dimensions", &self.dimensions)
            .finish()
    }
}

/// The remote settings of an `[embed]` section, or `None` for `onnx`. The API key is read
/// from the environment here, so a missing variable is reported before any request.
pub fn settings_for(embed: &crate::config::Embed) -> Result<Option<Settings>> {
    let service = match embed.provider.as_str() {
        "openai" => Service::OpenAi,
        "ollama" => Service::Ollama,
        _ => return Ok(None),
    };
    let default = match service {
        Service::OpenAi => OPENAI_URL,
        Service::Ollama => OLLAMA_URL,
    };
    let base_url = embed.base_url.clone().unwrap_or_else(|| default.to_owned());
    check_address(&base_url).map_err(Error::Model)?;
    let key = embed.api_key_env.as_deref().map(key_from_env).transpose()?;
    Ok(Some(Settings {
        service,
        base_url,
        model: embed.model.clone(),
        key,
        dimensions: embed.dimensions,
    }))
}

/// An embedder that asks a service for its vectors.
pub struct RemoteEmbedder {
    settings: Settings,
    client: JsonClient,
    /// Vector size: the configured one, or the first answer's.
    dims: usize,
    /// Tokens the service reported in its answers, summed over all requests.
    reported_tokens: usize,
    sleep: Box<dyn Fn(Duration) + Send>,
}

impl RemoteEmbedder {
    /// An embedder that sleeps for real between retries.
    pub fn new(settings: Settings) -> Result<Self> {
        Self::with_sleep(settings, Box::new(thread::sleep))
    }

    /// An embedder that hands every wait to `sleep`. Tests record the waits with it.
    pub fn with_sleep(settings: Settings, sleep: Box<dyn Fn(Duration) + Send>) -> Result<Self> {
        let client = JsonClient::new(Duration::from_secs(120))?;
        let dims = settings.dimensions.unwrap_or(0);
        Ok(Self {
            settings,
            client,
            dims,
            reported_tokens: 0,
            sleep,
        })
    }

    /// Tokens the service reported over all requests so far. Zero before the first answer.
    #[must_use]
    pub fn reported_tokens(&self) -> usize {
        self.reported_tokens
    }

    fn endpoint(&self) -> String {
        let base = self.settings.base_url.trim_end_matches('/');
        match self.settings.service {
            Service::OpenAi => format!("{base}/embeddings"),
            Service::Ollama => format!("{base}/api/embed"),
        }
    }

    fn body(&self, texts: &[&str]) -> Value {
        match self.settings.service {
            Service::OpenAi => {
                let mut body = json!({ "model": self.settings.model, "input": texts });
                if let (Some(dims), Some(object)) = (self.settings.dimensions, body.as_object_mut())
                {
                    object.insert("dimensions".to_owned(), json!(dims));
                }
                body
            }
            Service::Ollama => json!({ "model": self.settings.model, "input": texts }),
        }
    }

    /// One request, retried as the rules in the module say.
    fn send(&mut self, texts: &[&str]) -> Result<Value> {
        let body = self.body(texts);
        let mut attempt = 0;
        loop {
            let outcome = self.try_once(&body);
            match outcome {
                Attempt::Done(value) => return Ok(value),
                Attempt::Fail(message) => return Err(Error::Model(message)),
                Attempt::Retry(hint) if attempt < WAITS.len() => {
                    let wait = retry_wait(attempt, hint);
                    (self.sleep)(wait);
                    attempt += 1;
                }
                Attempt::Retry(_) => {
                    return Err(Error::Model(format!(
                        "the embedding service kept failing after {} retries",
                        WAITS.len()
                    )));
                }
            }
        }
    }

    fn try_once(&self, body: &Value) -> Attempt {
        let Ok(payload) = serde_json::to_vec(body) else {
            return Attempt::Fail("the request could not be written".to_owned());
        };
        match self
            .client
            .post(&self.endpoint(), self.settings.key.as_deref(), payload)
        {
            Err(PostError::Dropped) => Attempt::Retry(None),
            Err(PostError::Failed(message)) => Attempt::Fail(message),
            Ok(reply) => classify(reply),
        }
    }

    fn vectors_from(&mut self, value: &Value) -> Result<Vec<Vec<f32>>> {
        let vectors = match self.settings.service {
            Service::OpenAi => openai_vectors(value)?,
            Service::Ollama => ollama_vectors(value)?,
        };
        if let Some(tokens) = value.pointer("/usage/total_tokens").and_then(Value::as_u64) {
            self.reported_tokens += usize::try_from(tokens).unwrap_or(usize::MAX);
        }
        Ok(vectors)
    }

    /// Refuses a vector whose size differs from the index's. The first answer sets the size
    /// when none was configured.
    fn check_size(&mut self, vectors: &[Vec<f32>]) -> Result<()> {
        for vector in vectors {
            if self.dims == 0 {
                self.dims = vector.len();
            }
            if vector.len() != self.dims {
                return Err(Error::Model(format!(
                    "the embedding service answered vectors of {} values; the index holds {}, so nothing was written",
                    vector.len(),
                    self.dims
                )));
            }
        }
        Ok(())
    }
}

/// Outcome of one request.
enum Attempt {
    /// The request succeeded, with the parsed answer.
    Done(Value),
    /// Retry, after the server's Retry-After in seconds when it gave one.
    Retry(Option<u64>),
    /// The request failed, with the reason.
    Fail(String),
}

fn classify(reply: Reply) -> Attempt {
    if (200..300).contains(&reply.status) {
        // A body cut off by a dropped connection is asked for again, like the connection.
        let Some(text) = reply.body else {
            return Attempt::Retry(None);
        };
        return match serde_json::from_str::<Value>(&text) {
            Ok(value) => Attempt::Done(value),
            Err(_) => Attempt::Fail("the embedding service sent an unreadable answer".to_owned()),
        };
    }
    if is_retryable(reply.status) {
        Attempt::Retry(reply.retry_after)
    } else {
        Attempt::Fail(format!(
            "the embedding service answered {} and the request was not retried",
            reply.status
        ))
    }
}

/// Rate limits, request timeouts and server failures are retried; the rest are not.
#[must_use]
pub fn is_retryable(status: u16) -> bool {
    status == 429 || status == 408 || (500..600).contains(&status)
}

/// The wait before retry number `attempt` (from 0): the schedule, or the server's
/// Retry-After when that is longer, never more than [`MAX_WAIT`].
#[must_use]
pub fn retry_wait(attempt: usize, retry_after: Option<u64>) -> Duration {
    let scheduled = WAITS.get(attempt).copied().unwrap_or(MAX_WAIT.as_secs());
    let wanted = Duration::from_secs(scheduled.max(retry_after.unwrap_or(0)));
    wanted.min(MAX_WAIT)
}

fn openai_vectors(value: &Value) -> Result<Vec<Vec<f32>>> {
    #[derive(Deserialize)]
    struct Item {
        index: usize,
        embedding: Vec<f32>,
    }
    #[derive(Deserialize)]
    struct Answer {
        data: Vec<Item>,
    }
    let mut answer: Answer = serde_json::from_value(value.clone()).map_err(|err| {
        Error::Model(format!(
            "the embedding service sent an unexpected answer: {err}"
        ))
    })?;
    answer.data.sort_by_key(|item| item.index);
    Ok(answer.data.into_iter().map(|item| item.embedding).collect())
}

fn ollama_vectors(value: &Value) -> Result<Vec<Vec<f32>>> {
    #[derive(Deserialize)]
    struct Answer {
        embeddings: Vec<Vec<f32>>,
    }
    let answer: Answer = serde_json::from_value(value.clone()).map_err(|err| {
        Error::Model(format!(
            "the embedding service sent an unexpected answer: {err}"
        ))
    })?;
    Ok(answer.embeddings)
}

impl Embedder for RemoteEmbedder {
    fn model_id(&self) -> &str {
        &self.settings.model
    }

    /// Zero until the first answer, when no size was configured.
    fn dimensions(&self) -> usize {
        self.dims
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let value = self.send(texts)?;
        let vectors = self.vectors_from(&value)?;
        if vectors.len() != texts.len() {
            return Err(Error::Model(format!(
                "the embedding service answered {} vectors for {} texts",
                vectors.len(),
                texts.len()
            )));
        }
        self.check_size(&vectors)?;
        Ok(vectors)
    }

    /// No prefix: the remote models are not the e5 family.
    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        let mut vectors = self.embed_passages(&[text])?;
        vectors
            .pop()
            .ok_or_else(|| Error::Model("the embedding service answered no vector".to_owned()))
    }

    /// Estimate: one token per four characters. The real count is in [`Self::reported_tokens`].
    fn count_tokens(&self, text: &str) -> Result<usize> {
        Ok(text.chars().count().div_ceil(4))
    }

    fn batch_size(&self) -> usize {
        BATCH
    }

    fn service_tokens(&self) -> Option<usize> {
        Some(self.reported_tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_is_localhost_loopback_or_v6_loopback() {
        assert!(is_this_machine("http://localhost:11434"));
        assert!(is_this_machine("http://127.0.0.1:8080/v1"));
        assert!(is_this_machine("http://127.9.9.9"));
        assert!(is_this_machine("http://[::1]:11434"));
        assert!(!is_this_machine("https://api.openai.com/v1"));
        assert!(!is_this_machine("http://192.168.1.10:11434"));
        assert!(!is_this_machine("not a url"));
    }

    #[test]
    fn http_is_only_for_this_machine() {
        assert!(check_address("http://localhost:11434").is_ok());
        assert!(check_address("https://api.example.com").is_ok());
        assert!(check_address("http://api.example.com").is_err());
        assert!(check_address("ftp://localhost").is_err());
    }

    #[test]
    fn waits_grow_and_follow_retry_after_up_to_a_minute() {
        let waits: Vec<u64> = (0..5).map(|n| retry_wait(n, None).as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16]);
        assert_eq!(
            retry_wait(0, Some(10)).as_secs(),
            10,
            "longer Retry-After wins"
        );
        assert_eq!(
            retry_wait(0, Some(3600)).as_secs(),
            60,
            "capped at a minute"
        );
        assert_eq!(
            retry_wait(0, Some(0)).as_secs(),
            1,
            "shorter Retry-After is ignored"
        );
    }

    #[test]
    fn only_rate_limits_timeouts_and_server_failures_are_retried() {
        assert!(is_retryable(429));
        assert!(is_retryable(408));
        assert!(is_retryable(502));
        assert!(!is_retryable(400));
        assert!(!is_retryable(401));
    }

    #[test]
    fn openai_answers_are_put_back_in_input_order() {
        let value = json!({
            "data": [
                { "index": 1, "embedding": [2.0] },
                { "index": 0, "embedding": [1.0] }
            ],
            "usage": { "total_tokens": 7 }
        });
        assert_eq!(
            openai_vectors(&value).expect("reads"),
            vec![vec![1.0], vec![2.0]]
        );
    }

    #[test]
    fn a_missing_variable_is_named_and_the_key_is_not_shown() {
        let name = "BASAMENTO_TEST_SURELY_UNSET_KEY";
        let message = key_from_env(name).expect_err("unset").to_string();
        assert!(message.contains(name), "{message}");
    }

    #[test]
    fn tokens_are_estimated_by_characters() {
        let embedder = RemoteEmbedder::new(Settings {
            service: Service::Ollama,
            base_url: OLLAMA_URL.to_owned(),
            model: "m".to_owned(),
            key: None,
            dimensions: None,
        })
        .expect("builds");
        assert_eq!(embedder.count_tokens("abcdefgh").expect("counts"), 2);
        assert_eq!(embedder.count_tokens("abcdefghi").expect("counts"), 3);
        assert_eq!(embedder.dimensions(), 0, "unknown until the first answer");
        assert_eq!(embedder.batch_size(), 64);
    }
}
