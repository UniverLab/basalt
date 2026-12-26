//! Fetching the model files once per user, checked against SHA-256 values pinned here.
//!
//! Files live in `~/.basamento/models` and are shared by every collection. A download
//! goes to a temporary name and is moved into place only after its hash matches, so
//! an interrupted download never leaves a file that later runs would trust.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::Progress;

/// One file to download: where it comes from and what it must hash to.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    /// Upstream file name, named in progress and error messages.
    pub name: &'static str,
    /// Where the asset is downloaded from.
    pub url: &'static str,
    /// File name inside the store directory.
    pub file: &'static str,
    /// Expected size in bytes.
    pub bytes: u64,
    /// Expected SHA-256 of the file, in hex.
    pub sha256: &'static str,
}

/// Hugging Face revision `614241f622f53c4eeff9890bdc4f31cfecc418b3` of the default model.
pub const MODEL: Asset = Asset {
    name: "model.onnx",
    url: "https://huggingface.co/intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx/model.onnx",
    file: "multilingual-e5-small.onnx",
    bytes: 470_268_510,
    sha256: "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
};

/// Tokenizer of the same revision as [`MODEL`].
pub const TOKENIZER: Asset = Asset {
    name: "tokenizer.json",
    url: "https://huggingface.co/intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx/tokenizer.json",
    file: "multilingual-e5-small-tokenizer.json",
    bytes: 17_082_730,
    sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
};

/// Paths of the verified model files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    /// Path of the model file.
    pub model: PathBuf,
    /// Path of the tokenizer file.
    pub tokenizer: PathBuf,
}

/// Downloads a URL into a file. Tests replace this to avoid the network.
pub trait Fetcher {
    /// Writes the body of `url` to `dest`. The error text is shown to the person.
    fn download(&self, url: &str, dest: &Path) -> std::result::Result<(), String>;
}

/// The real downloader, over HTTPS.
pub struct HttpFetcher;

impl Fetcher for HttpFetcher {
    fn download(&self, url: &str, dest: &Path) -> std::result::Result<(), String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(3600))
            .build()
            .map_err(|err| err.to_string())?;
        let mut response = client
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|err| err.to_string())?;
        let mut file = File::create(dest).map_err(|err| err.to_string())?;
        io::copy(&mut response, &mut file).map_err(|err| err.to_string())?;
        Ok(())
    }
}

/// Directory that holds the model files, under the Basamento home.
#[must_use]
pub fn models_dir(home: &Path) -> PathBuf {
    home.join("models")
}

/// Makes sure the default model's two files are present and verified.
pub fn model_files(
    home: &Path,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<ModelFiles> {
    let dir = models_dir(home);
    Ok(ModelFiles {
        model: ensure_file(&dir, &MODEL, fetcher, progress)?,
        tokenizer: ensure_file(&dir, &TOKENIZER, fetcher, progress)?,
    })
}

/// Returns the verified path of `asset` in `dir`, downloading it first when absent.
///
/// A file that does not hash to the pinned value is deleted and an error is returned.
pub fn ensure_file(
    dir: &Path,
    asset: &Asset,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    let path = dir.join(asset.file);
    if path.is_file() {
        return verified(&path, asset).map(|()| path);
    }
    progress(Progress::Download {
        name: asset.name,
        url: asset.url,
        bytes: asset.bytes,
    });
    fs::create_dir_all(dir).map_err(|source| Error::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let temp = dir.join(format!("{}.download-{}", asset.file, std::process::id()));
    let _guard = RemoveOnDrop::new(temp.clone());
    fetcher.download(asset.url, &temp).map_err(|reason| Error::Network {
        message: format!(
            "could not fetch {} from {} ({reason}). Check the connection and run `basamento sync` again; the index is unchanged.",
            asset.name, asset.url
        ),
    })?;
    verified(&temp, asset)?;
    fs::rename(&temp, &path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

/// Checks the hash of `path`; on mismatch deletes it and fails.
pub fn verified(path: &Path, asset: &Asset) -> Result<()> {
    let actual = file_sha256(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if actual == asset.sha256 {
        return Ok(());
    }
    let _ = fs::remove_file(path);
    Err(Error::Model(format!(
        "{} failed its SHA-256 check (expected {}, got {actual}) and was deleted. Run `basamento sync` again to download it.",
        asset.name, asset.sha256
    )))
}

/// SHA-256 of a file, in lowercase hex.
pub fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let chunk = buffer
            .get(..read)
            .ok_or_else(|| io::Error::other("read more bytes than the buffer holds"))?;
        hasher.update(chunk);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Deletes a temporary file when it goes out of scope, unless it was renamed first.
pub struct RemoveOnDrop(PathBuf);

impl RemoveOnDrop {
    /// Guards `path`; it is removed on drop if it still exists.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A web address split into the parts the remote embedding services need. Read from its
/// text; names are not resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// Scheme of the address, such as https.
    pub scheme: String,
    /// The host as written; an IPv6 address keeps its brackets.
    pub host: String,
    /// The port, when the address writes one.
    pub port: Option<u16>,
}

/// Splits `text` as a web address, or `None` when it is not one.
#[must_use]
pub fn split_address(text: &str) -> Option<Address> {
    let url = reqwest::Url::parse(text).ok()?;
    Some(Address {
        scheme: url.scheme().to_owned(),
        host: url.host_str()?.to_owned(),
        port: url.port(),
    })
}

/// What a service answered to one request.
#[derive(Debug)]
pub struct Reply {
    /// HTTP status code.
    pub status: u16,
    /// The `Retry-After` of the answer, in seconds, when it gave a number.
    pub retry_after: Option<u64>,
    /// The body, or `None` when it could not be read to the end.
    pub body: Option<String>,
}

/// Why a request got no answer.
#[derive(Debug)]
pub enum PostError {
    /// The connection timed out, was refused or was dropped: worth asking again.
    Dropped,
    /// Any other failure, with the reason; it is not retried.
    Failed(String),
}

#[cfg(feature = "store-qdrant")]
/// Lets the Qdrant store send its requests through the JSON client; the key goes in a header.
impl crate::qdrant::Transport for JsonClient {
    fn send(
        &self,
        verb: crate::qdrant::Verb,
        url: &str,
        api_key: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value)> {
        self.request(verb, url, api_key, body)
    }
}

/// The client of the JSON requests the remote embedding services take.
pub struct JsonClient(reqwest::blocking::Client);

impl JsonClient {
    /// A client whose requests give up after `timeout`.
    pub fn new(timeout: Duration) -> Result<Self> {
        reqwest::blocking::Client::builder()
            .timeout(timeout)
            .build()
            .map(Self)
            .map_err(|err| Error::Network {
                message: err.to_string(),
            })
    }

    #[cfg(feature = "store-qdrant")]
    /// Sends one JSON request of any verb. `api_key` goes in the `api-key` header. The error
    /// names the failure, never the key.
    pub fn request(
        &self,
        verb: crate::qdrant::Verb,
        url: &str,
        api_key: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value)> {
        use crate::qdrant::Verb;
        let method = match verb {
            Verb::Get => reqwest::Method::GET,
            Verb::Put => reqwest::Method::PUT,
            Verb::Post => reqwest::Method::POST,
            Verb::Delete => reqwest::Method::DELETE,
        };
        let mut request = self.0.request(method, url);
        if let Some(key) = api_key {
            request = request.header("api-key", key);
        }
        if let Some(body) = body {
            let bytes = serde_json::to_vec(body).map_err(|err| Error::Internal(err.to_string()))?;
            request = request.header(CONTENT_TYPE, "application/json").body(bytes);
        }
        let response = request.send().map_err(|err| Error::Store {
            message: format!("the Qdrant server did not answer: {}", err.without_url()),
        })?;
        let status = response.status().as_u16();
        let text = response.text().map_err(|err| Error::Store {
            message: format!("the Qdrant answer could not be read: {}", err.without_url()),
        })?;
        let value = if text.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
        };
        Ok((status, value))
    }

    /// Sends `payload` as JSON to `url`, with `bearer` as the authorization when it is given.
    pub fn post(
        &self,
        url: &str,
        bearer: Option<&str>,
        payload: Vec<u8>,
    ) -> std::result::Result<Reply, PostError> {
        let mut request = self
            .0
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .body(payload);
        if let Some(key) = bearer {
            request = request.header(AUTHORIZATION, format!("Bearer {key}"));
        }
        match request.send() {
            Err(err) if err.is_timeout() || err.is_connect() || err.is_request() => {
                Err(PostError::Dropped)
            }
            Err(err) => Err(PostError::Failed(format!(
                "the embedding service could not be reached: {err}"
            ))),
            Ok(response) => {
                let retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|text| text.trim().parse::<u64>().ok());
                Ok(Reply {
                    status: response.status().as_u16(),
                    retry_after,
                    body: response.text().ok(),
                })
            }
        }
    }
}
