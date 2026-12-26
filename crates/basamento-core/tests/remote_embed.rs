//! The remote embedding services, against a local HTTP server that imitates them: success,
//! rate limits, failures, wrong vector sizes, and missing or secret API keys. No test uses
//! the network beyond this machine.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use basamento_core::config::Embed;
use basamento_core::embed::remote::{settings_for, RemoteEmbedder, Service, Settings};
use basamento_core::embed::{load_for_collection, Embedder};
use basamento_core::error::Error;
use basamento_core::sync::sync_with_in;
use serde_json::json;
use std::fs;

/// One scripted answer: the status line, extra headers, and the body.
#[cfg(test)]
struct Reply {
    status: &'static str,
    headers: &'static str,
    body: String,
}

#[cfg(test)]
fn ok(body: serde_json::Value) -> Reply {
    Reply {
        status: "200 OK",
        headers: "",
        body: body.to_string(),
    }
}

#[cfg(test)]
fn fail(status: &'static str, body: &str) -> Reply {
    Reply {
        status,
        headers: "",
        body: body.to_owned(),
    }
}

/// Requests the fake server received: the body of each, in order.
#[cfg(test)]
type Seen = Arc<Mutex<Vec<String>>>;

/// Starts a server that answers the next requests with `replies`, in order, and returns its
/// address and the bodies it received.
#[cfg(test)]
fn serve(replies: Vec<Reply>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let seen_in_thread = Arc::clone(&seen);
    thread::spawn(move || {
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let body = read_body(&mut stream);
            seen_in_thread.lock().expect("lock").push(body);
            write_reply(&mut stream, &reply);
        }
    });
    (address, seen)
}

#[cfg(test)]
fn read_body(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("reads a header");
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().expect("a length");
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("reads the body");
    String::from_utf8(body).expect("utf8")
}

#[cfg(test)]
fn write_reply(stream: &mut TcpStream, reply: &Reply) {
    let text = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{}",
        reply.status,
        reply.body.len(),
        reply.headers,
        reply.body
    );
    stream.write_all(text.as_bytes()).expect("writes");
}

#[cfg(test)]
fn settings(base_url: &str, service: Service, dimensions: Option<usize>) -> Settings {
    Settings {
        service,
        base_url: base_url.to_owned(),
        model: "test-model".to_owned(),
        key: None,
        dimensions,
    }
}

/// An embedder whose waits are recorded instead of slept.
#[cfg(test)]
fn recording(settings: Settings) -> (RemoteEmbedder, Arc<Mutex<Vec<Duration>>>) {
    let waits = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&waits);
    let embedder = RemoteEmbedder::with_sleep(
        settings,
        Box::new(move |wait| sink.lock().expect("lock").push(wait)),
    )
    .expect("builds");
    (embedder, waits)
}

#[cfg(test)]
fn openai_answer(vectors: &[Vec<f32>]) -> serde_json::Value {
    let data: Vec<_> = vectors
        .iter()
        .enumerate()
        .rev()
        .map(|(index, vector)| json!({ "index": index, "embedding": vector }))
        .collect();
    json!({ "data": data, "usage": { "total_tokens": 9 } })
}

#[test]
#[cfg(test)]
fn openai_success_returns_vectors_in_order_and_reports_tokens() {
    let (base, seen) = serve(vec![ok(openai_answer(&[
        vec![1.0, 0.0, 0.0],
        vec![0.0, 1.0, 0.0],
    ]))]);
    let (mut embedder, waits) = recording(settings(&base, Service::OpenAi, Some(3)));
    let vectors = embedder
        .embed_passages(&["first", "second"])
        .expect("embeds");
    assert_eq!(vectors, vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]]);
    assert_eq!(embedder.reported_tokens(), 9);
    assert!(waits.lock().expect("lock").is_empty(), "no retry needed");
    let body: serde_json::Value =
        serde_json::from_str(&seen.lock().expect("lock")[0]).expect("json");
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["input"], json!(["first", "second"]));
    assert_eq!(body["dimensions"], 3);
}

#[test]
#[cfg(test)]
fn ollama_success_reads_embeddings() {
    let (base, seen) = serve(vec![ok(json!({ "embeddings": [[0.5, 0.5]] }))]);
    let (mut embedder, _) = recording(settings(&base, Service::Ollama, None));
    let vectors = embedder.embed_passages(&["hello"]).expect("embeds");
    assert_eq!(vectors, vec![vec![0.5, 0.5]]);
    assert_eq!(embedder.dimensions(), 2, "the first answer sets the size");
    let body: serde_json::Value =
        serde_json::from_str(&seen.lock().expect("lock")[0]).expect("json");
    assert_eq!(body["input"], json!(["hello"]));
}

#[test]
#[cfg(test)]
fn a_rate_limit_is_retried_after_one_second() {
    let (base, seen) = serve(vec![
        fail("429 Too Many Requests", "{}"),
        ok(openai_answer(&[vec![1.0, 2.0]])),
    ]);
    let (mut embedder, waits) = recording(settings(&base, Service::OpenAi, Some(2)));
    let vectors = embedder.embed_passages(&["text"]).expect("embeds");
    assert_eq!(vectors, vec![vec![1.0, 2.0]]);
    assert_eq!(*waits.lock().expect("lock"), vec![Duration::from_secs(1)]);
    assert_eq!(
        seen.lock().expect("lock").len(),
        2,
        "the request was sent again"
    );
}

#[test]
#[cfg(test)]
fn a_server_failure_is_retried_five_times_with_growing_waits_then_fails() {
    let replies = (0..6)
        .map(|_| fail("500 Internal Server Error", "{}"))
        .collect();
    let (base, seen) = serve(replies);
    let (mut embedder, waits) = recording(settings(&base, Service::OpenAi, Some(2)));
    let error = embedder
        .embed_passages(&["text"])
        .expect_err("gives up after five retries");
    let waits: Vec<u64> = waits
        .lock()
        .expect("lock")
        .iter()
        .map(Duration::as_secs)
        .collect();
    assert_eq!(waits, vec![1, 2, 4, 8, 16]);
    assert_eq!(
        seen.lock().expect("lock").len(),
        6,
        "one try and five retries"
    );
    assert!(error.to_string().contains("5 retries"), "{error}");
}

#[test]
#[cfg(test)]
fn a_bad_request_is_not_retried() {
    let (base, seen) = serve(vec![fail("400 Bad Request", "{}")]);
    let (mut embedder, waits) = recording(settings(&base, Service::OpenAi, Some(2)));
    let error = embedder
        .embed_passages(&["text"])
        .expect_err("fails at once");
    assert!(waits.lock().expect("lock").is_empty());
    assert_eq!(seen.lock().expect("lock").len(), 1);
    assert!(error.to_string().contains("400"), "{error}");
}

#[test]
#[cfg(test)]
fn a_vector_of_another_size_is_refused() {
    let (base, _) = serve(vec![ok(openai_answer(&[vec![1.0, 2.0]]))]);
    let (mut embedder, _) = recording(settings(&base, Service::OpenAi, Some(3)));
    let error = embedder
        .embed_passages(&["text"])
        .expect_err("refused before writing");
    assert!(matches!(error, Error::Model(_)), "{error:?}");
    assert!(error.to_string().contains("nothing was written"), "{error}");
}

#[test]
#[cfg(test)]
fn a_secret_key_is_sent_but_never_shown_in_an_error() {
    let secret = "sk-test-secret-7731";
    let (base, seen) = serve(vec![fail("401 Unauthorized", "{}")]);
    let mut settings = settings(&base, Service::OpenAi, Some(2));
    settings.key = Some(secret.to_owned());
    let (mut embedder, _) = recording(settings);
    let error = embedder
        .embed_passages(&["text"])
        .expect_err("refused by the service");
    assert!(!error.to_string().contains(secret), "{error}");
    assert_eq!(seen.lock().expect("lock").len(), 1);
}

#[test]
#[cfg(test)]
fn a_missing_key_variable_is_named_in_the_error() {
    let name = "BASAMENTO_REMOTE_TEST_KEY_NOT_SET";
    let embed = Embed {
        provider: "openai".to_owned(),
        model: "m".to_owned(),
        local: Default::default(),
        api_key_env: Some(name.to_owned()),
        base_url: Some("https://api.example.com/v1".to_owned()),
        dimensions: None,
        price_per_million_tokens: None,
    };
    let error = settings_for(&embed).expect_err("the variable is unset");
    assert!(error.to_string().contains(name), "{error}");
}

#[test]
#[cfg(test)]
fn settings_for_reads_no_key_when_no_variable_is_named() {
    let embed = Embed {
        provider: "openai".to_owned(),
        model: "m".to_owned(),
        local: Default::default(),
        api_key_env: None,
        base_url: None,
        dimensions: None,
        price_per_million_tokens: None,
    };
    let settings = settings_for(&embed).expect("reads");
    assert!(settings.is_some_and(|s| s.key.is_none()));
}

#[test]
#[cfg(test)]
fn a_remote_collection_without_a_confirmed_host_refuses_to_search() {
    let root = tempfile::tempdir().expect("temp dir");
    let embed = Embed {
        provider: "ollama".to_owned(),
        model: "m".to_owned(),
        local: Default::default(),
        api_key_env: None,
        base_url: Some("https://ollama.example.com".to_owned()),
        dimensions: Some(4),
        price_per_million_tokens: None,
    };
    let mut progress = |_: basamento_core::Progress| {};
    let refused = load_for_collection(root.path(), None, &embed, &mut progress);
    let message = refused.err().expect("refused").to_string();
    assert!(message.contains("run sync first"), "{message}");
    assert!(message.contains("ollama.example.com"), "{message}");
}

#[test]
#[cfg(test)]
fn a_local_service_needs_no_confirmation_to_search() {
    let root = tempfile::tempdir().expect("temp dir");
    let (base, _) = serve(vec![]);
    let embed = Embed {
        provider: "ollama".to_owned(),
        model: "m".to_owned(),
        local: Default::default(),
        api_key_env: None,
        base_url: Some(base),
        dimensions: None,
        price_per_million_tokens: None,
    };
    let mut progress = |_: basamento_core::Progress| {};
    assert!(load_for_collection(root.path(), None, &embed, &mut progress).is_ok());
}

#[cfg(test)]
fn vectors_of(count: usize) -> Vec<Vec<f32>> {
    (0..count).map(|_| vec![1.0, 0.0]).collect()
}

#[test]
fn a_remote_sync_without_yes_and_without_a_terminal_sends_nothing() {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return;
    }
    let folder = tempfile::tempdir().expect("temp dir");
    fs::write(
        folder.path().join("basamento.toml"),
        "[embed]\nprovider = \"openai\"\nmodel = \"m\"\nbase_url = \"https://api.example.invalid/v1\"\n",
    )
    .expect("config");
    fs::write(folder.path().join("note.md"), "Text that must not leave.\n").expect("note");
    let error =
        basamento_core::sync::sync_in_confirmed(folder.path(), None, false, false, &mut |_| {})
            .expect_err("refused without a confirmation");
    let message = error.to_string();
    assert!(message.contains("--yes"), "{message}");
    assert!(message.contains("Nothing was sent"), "{message}");
    assert!(
        !folder.path().join(".basamento/consent.json").exists(),
        "nothing was confirmed"
    );
}

#[test]
fn a_failed_batch_keeps_the_embedded_passages_and_the_next_sync_continues() {
    let folder = tempfile::tempdir().expect("temp dir");
    fs::write(folder.path().join("basamento.toml"), "").expect("config");
    for index in 0..70 {
        fs::write(
            folder.path().join(format!("note{index}.md")),
            format!("Passage number {index} is about topic {index}.\n"),
        )
        .expect("note");
    }
    // The first batch of 64 passages is answered; the second batch fails until retries run out.
    let mut replies = vec![ok(openai_answer(&vectors_of(64)))];
    replies.extend((0..6).map(|_| fail("500 Internal Server Error", "{}")));
    let (base, _) = serve(replies);
    let (mut embedder, _) = recording(settings(&base, Service::OpenAi, Some(2)));
    let first = sync_with_in(folder.path(), None, &mut embedder, &mut |_| {});
    assert!(first.is_err(), "the second batch was not embedded");

    // The next sync embeds only what is missing: the six passages of the failed batch.
    let (base, seen) = serve(vec![ok(openai_answer(&vectors_of(6)))]);
    let (mut embedder, _) = recording(settings(&base, Service::OpenAi, Some(2)));
    let report = sync_with_in(folder.path(), None, &mut embedder, &mut |_| {})
        .expect("the next sync continues");
    assert_eq!(report.embedded, 6, "only the missing passages are embedded");
    let body: serde_json::Value =
        serde_json::from_str(&seen.lock().expect("lock")[0]).expect("json");
    assert_eq!(body["input"].as_array().map(Vec::len), Some(6));
}
