//! Model file fetching, checked without the network: the real downloader talks to a
//! server on 127.0.0.1 that this test starts, and every other path uses a fake.

use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread;

use basamento_core::embed::fetch::{
    self, ensure_file, file_sha256, models_dir, verified, Asset, Fetcher, HttpFetcher, RemoveOnDrop,
};
use basamento_core::{Error, Progress};
use tempfile::TempDir;

const BODY: &[u8] = b"hello basamento";

/// Serves one canned HTTP response to the next connection, then stops.
#[cfg(test)]
fn serve_once(status: &'static str, body: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local port");
    let addr = listener.local_addr().expect("local address");
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    format!("http://{addr}/file.bin")
}

/// A port nobody listens on: bind, note it, and close the listener again.
#[cfg(test)]
fn closed_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local port");
    let addr = listener.local_addr().expect("local address");
    drop(listener);
    format!("http://{addr}/file.bin")
}

#[cfg(test)]
fn asset_for(content: &[u8], dir: &Path) -> (Asset, PathBuf) {
    let source = dir.join("source.bin");
    fs::write(&source, content).expect("source written");
    let sha256 = file_sha256(&source).expect("hash");
    let asset = Asset {
        name: "test.bin",
        url: "http://127.0.0.1/test.bin",
        file: "test.bin",
        bytes: content.len() as u64,
        sha256: Box::leak(sha256.into_boxed_str()),
    };
    (asset, source)
}

/// Copies a fixed file into the destination, as a successful download would.
struct CopyFetcher {
    from: PathBuf,
    calls: RefCell<usize>,
}

impl Fetcher for CopyFetcher {
    fn download(&self, _url: &str, dest: &Path) -> Result<(), String> {
        *self.calls.borrow_mut() += 1;
        fs::copy(&self.from, dest)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Always fails, as an offline machine would.
struct OfflineFetcher;

impl Fetcher for OfflineFetcher {
    fn download(&self, _url: &str, _dest: &Path) -> Result<(), String> {
        Err("no route to host".to_owned())
    }
}

/// Writes bytes that do not match any pinned hash.
struct WrongBytesFetcher;

impl Fetcher for WrongBytesFetcher {
    fn download(&self, _url: &str, dest: &Path) -> Result<(), String> {
        fs::write(dest, b"not the model").map_err(|e| e.to_string())
    }
}

#[test]
fn http_fetcher_writes_the_body_of_a_successful_response() {
    let dir = TempDir::new().expect("temp dir");
    let url = serve_once("200 OK", BODY);
    let dest = dir.path().join("out.bin");
    HttpFetcher.download(&url, &dest).expect("download works");
    assert_eq!(fs::read(&dest).expect("written"), BODY);
}

#[test]
fn http_fetcher_refuses_an_error_status() {
    let dir = TempDir::new().expect("temp dir");
    let url = serve_once("404 Not Found", b"missing");
    let reason = HttpFetcher
        .download(&url, &dir.path().join("out.bin"))
        .expect_err("404 is an error");
    assert!(reason.contains("404"), "reason was {reason}");
}

#[test]
fn http_fetcher_reports_a_closed_port() {
    let dir = TempDir::new().expect("temp dir");
    let result = HttpFetcher.download(&closed_port_url(), &dir.path().join("out.bin"));
    assert!(result.is_err());
}

#[test]
fn http_fetcher_reports_an_unwritable_destination() {
    let dir = TempDir::new().expect("temp dir");
    let url = serve_once("200 OK", BODY);
    let dest = dir.path().join("no-such-folder/out.bin");
    assert!(HttpFetcher.download(&url, &dest).is_err());
}

#[test]
fn verified_file_is_accepted_and_kept() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, source) = asset_for(BODY, dir.path());
    assert!(verified(&source, &asset).is_ok());
    assert!(source.exists());
}

#[test]
fn wrong_hash_deletes_the_file_and_names_both_hashes() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, source) = asset_for(BODY, dir.path());
    fs::write(&source, b"tampered").expect("tampered");
    match verified(&source, &asset) {
        Err(Error::Model(message)) => {
            assert!(message.contains(asset.sha256));
            assert!(message.contains("deleted"));
        }
        other => panic!("expected a model error, got {other:?}"),
    }
    assert!(!source.exists());
}

#[test]
fn hashing_a_missing_file_is_an_io_error() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, _) = asset_for(BODY, dir.path());
    let missing = dir.path().join("missing.bin");
    assert!(matches!(verified(&missing, &asset), Err(Error::Io { .. })));
    assert!(file_sha256(&missing).is_err());
}

#[test]
fn present_file_is_reused_without_downloading() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, source) = asset_for(BODY, dir.path());
    let store = dir.path().join("store");
    fs::create_dir_all(&store).expect("store");
    fs::copy(&source, store.join(asset.file)).expect("copied in");
    let fetcher = CopyFetcher {
        from: source,
        calls: RefCell::new(0),
    };
    let mut seen = Vec::new();
    let path = ensure_file(&store, &asset, &fetcher, &mut |p| seen.push(p)).expect("reused");
    assert_eq!(path, store.join(asset.file));
    assert_eq!(*fetcher.calls.borrow(), 0);
    assert!(seen.is_empty());
}

#[test]
fn missing_file_is_downloaded_announced_and_verified() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, source) = asset_for(BODY, dir.path());
    let store = dir.path().join("store");
    let fetcher = CopyFetcher {
        from: source,
        calls: RefCell::new(0),
    };
    let mut seen = Vec::new();
    let path = ensure_file(&store, &asset, &fetcher, &mut |p| seen.push(p)).expect("downloaded");
    assert_eq!(fs::read(&path).expect("installed"), BODY);
    assert_eq!(*fetcher.calls.borrow(), 1);
    assert_eq!(
        seen,
        vec![Progress::Download {
            name: "test.bin",
            url: "http://127.0.0.1/test.bin",
            bytes: BODY.len() as u64,
        }]
    );
    let leftovers = fs::read_dir(&store).expect("store listed").count();
    assert_eq!(leftovers, 1, "the temporary download is gone");
}

#[test]
fn failed_download_is_a_network_error_and_leaves_nothing_behind() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, _) = asset_for(BODY, dir.path());
    let store = dir.path().join("store");
    match ensure_file(&store, &asset, &OfflineFetcher, &mut |_| {}) {
        Err(Error::Network { message }) => {
            assert!(message.contains("no route to host"));
            assert!(message.contains(asset.url));
            assert!(message.contains("basamento sync"));
        }
        other => panic!("expected a network error, got {other:?}"),
    }
    assert_eq!(fs::read_dir(&store).expect("store").count(), 0);
}

#[test]
fn download_with_wrong_bytes_is_refused() {
    let dir = TempDir::new().expect("temp dir");
    let (asset, _) = asset_for(BODY, dir.path());
    let store = dir.path().join("store");
    let result = ensure_file(&store, &asset, &WrongBytesFetcher, &mut |_| {});
    assert!(matches!(result, Err(Error::Model(_))));
    assert!(!store.join(asset.file).exists());
}

#[test]
fn model_files_stop_at_the_first_failed_download() {
    let dir = TempDir::new().expect("temp dir");
    let mut seen = Vec::new();
    let result = fetch::model_files(dir.path(), &OfflineFetcher, &mut |p| seen.push(p));
    match result {
        Err(Error::Network { message }) => assert!(message.contains("model.onnx")),
        other => panic!("expected a network error, got {other:?}"),
    }
    assert_eq!(
        seen.len(),
        1,
        "the tokenizer is not fetched after the model fails"
    );
    assert!(models_dir(dir.path()).ends_with("models"));
}

#[test]
fn remove_on_drop_deletes_the_file_it_guards() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("scratch");
    fs::write(&path, b"x").expect("scratch");
    drop(RemoveOnDrop::new(path.clone()));
    assert!(!path.exists());
    drop(RemoveOnDrop::new(path));
}

#[test]
fn only_the_default_model_is_loaded() {
    let dir = TempDir::new().expect("temp dir");
    let config_path = dir.path().join("basamento.toml");
    match basamento_core::embed::load_embed(
        dir.path(),
        &config_path,
        &embed_named("someone/other-model"),
        &OfflineFetcher,
        &mut |_| {},
    ) {
        Err(Error::Config { path, message }) => {
            assert_eq!(path, config_path);
            assert!(message.contains("someone/other-model"));
        }
        Err(other) => panic!("expected a config error, got {other:?}"),
        Ok(_) => panic!("an unknown model must not load"),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn default_model_needs_onnx_runtime_first() {
    let dir = TempDir::new().expect("temp dir");
    let config_path = dir.path().join("basamento.toml");
    let mut seen = Vec::new();
    match basamento_core::embed::load_embed(
        dir.path(),
        &config_path,
        &embed_named(basamento_core::embed::MODEL_ID),
        &OfflineFetcher,
        &mut |p| seen.push(p),
    ) {
        Err(Error::Network { message }) => {
            assert!(
                message.contains("onnxruntime-linux-x64"),
                "message was {message}"
            );
        }
        Err(other) => panic!("expected a network error, got {other:?}"),
        Ok(_) => panic!("nothing can load without the files"),
    }
    assert!(!seen.is_empty());
}

/// The `[embed]` settings of an ONNX model called `model`, with nothing else set.
fn embed_named(model: &str) -> basamento_core::config::Embed {
    basamento_core::config::Embed {
        provider: "onnx".to_owned(),
        model: model.to_owned(),
        local: Default::default(),
        api_key_env: None,
        base_url: None,
        dimensions: None,
        price_per_million_tokens: None,
    }
}
