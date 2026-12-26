//! [`Source`] over an operator: lists the objects under the root, classifies each one as the
//! folder source does, and reads bytes by path. Nothing here writes.

use std::future::IntoFuture;
use std::path::Path;

use opendal::{Metadata, Operator};

use super::rules::Rules;
use super::{address, connect, redact, Env, MAX_OBJECT_BYTES};
use crate::config::Remote;
use crate::contract::{Item, Listing, Source};
use crate::error::{Error, Result};
use crate::scan::{has_extension, kind_of};

/// The name of a file that lists what git ignores, in a folder.
const GITIGNORE: &str = ".gitignore";
/// The same name below a folder, with the folder before it.
const GITIGNORE_BELOW: &str = "/.gitignore";

/// The MIME type prefix of files only Google Workspace has (documents, sheets, slides).
const GOOGLE_NATIVE: &str = "application/vnd.google-apps.";
/// The reason a Google-native file is listed as skipped: it has no bytes to read.
const GOOGLE_NATIVE_REASON: &str = "Google-native file, export it first";

pub struct RemoteSource {
    operator: Operator,
    remote: Remote,
    secrets: Vec<String>,
    runtime: tokio::runtime::Runtime,
    /// Extra extensions the commands read, lowercase and without the dot.
    extra: Vec<String>,
    /// Whether the `.gitignore` files of the objects are applied, as `respect_gitignore` says.
    gitignore: bool,
}

impl RemoteSource {
    /// Connects to the service of `remote`, reading the credentials with `env`. Nothing is
    /// listed or read here.
    pub fn new(remote: &Remote, env: Env) -> Result<Self> {
        let (operator, secrets) = connect(remote, env)?;
        Self::from_parts(operator, remote, secrets)
    }

    fn from_parts(operator: Operator, remote: &Remote, secrets: Vec<String>) -> Result<Self> {
        // The HTTP transport and executor are installed once per process; the first call does it.
        opendal::install_default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| Error::Internal(format!("runtime for the remote source: {err}")))?;
        Ok(Self {
            operator,
            remote: remote.clone(),
            secrets,
            runtime,
            extra: Vec::new(),
            gitignore: false,
        })
    }

    /// A source over an operator the caller built (the in-memory service in tests). Its
    /// credentials are not redacted: it holds none.
    #[doc(hidden)]
    pub fn over(operator: Operator, remote: &Remote) -> Result<Self> {
        Self::from_parts(operator, remote, Vec::new())
    }

    /// Also lists the files with these extensions, as the folder source does.
    #[must_use]
    pub fn with_extensions(mut self, extra: &[String]) -> Self {
        self.extra = extra.to_vec();
        self
    }

    /// Applies the `.gitignore` files of the objects too, as the folder source does with
    /// `respect_gitignore`.
    #[must_use]
    pub fn with_gitignore(mut self, on: bool) -> Self {
        self.gitignore = on;
        self
    }

    /// Runs one operator call to completion. The error is made safe to show.
    fn run<T>(&self, call: impl IntoFuture<Output = opendal::Result<T>>) -> Result<T> {
        self.runtime
            .block_on(call.into_future())
            .map_err(|err| Error::Network {
                message: redact(&err.to_string(), &self.secrets),
            })
    }

    /// The address of `rel` in the service, without credentials: `s3://bucket/key`,
    /// `azblob://account/container/path` or `gdrive://folder/path`.
    #[must_use]
    pub fn address(&self, rel: &str) -> String {
        address(&self.remote, rel)
    }
}

/// The object key of `rel` under `prefix`, with no doubled or leading slashes.
pub(super) fn key(prefix: Option<&str>, rel: &str) -> String {
    match prefix
        .map(|p| p.trim_matches('/'))
        .filter(|p| !p.is_empty())
    {
        Some(prefix) => format!("{prefix}/{rel}"),
        None => rel.to_owned(),
    }
}

impl Source for RemoteSource {
    fn list(&self) -> Result<Listing> {
        let entries = self.run(self.operator.list_with("/").recursive(true))?;
        let files: Vec<_> = entries
            .into_iter()
            .filter(|entry| !entry.metadata().is_dir())
            .map(|entry| (entry.path().trim_start_matches('/').to_owned(), entry))
            .collect();
        let rules = self.rules(files.iter().map(|(rel, _)| rel.as_str()))?;
        let mut listing = Listing::default();
        for (rel, entry) in files {
            let meta = entry.metadata();
            if is_hidden(&rel) || rules.excludes(&rel) {
                continue;
            }
            match classify(&rel, meta, &self.extra) {
                Ok(item) => listing.items.push(item),
                Err(reason) => listing.skipped.push((rel, reason)),
            }
        }
        listing.items.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(listing)
    }

    fn read(&self, rel: &str) -> Result<Vec<u8>> {
        Ok(self.run(self.operator.read(rel))?.to_vec())
    }

    fn uri(&self, rel: &str) -> Option<String> {
        Some(self.address(rel))
    }
}

impl RemoteSource {
    /// The exclusion rules, read from the `.ragignore` at the root and, when asked, from each
    /// `.gitignore` object. Only these rule objects are read; nothing is written.
    fn rules<'a>(&self, rels: impl Iterator<Item = &'a str>) -> Result<Rules> {
        let rels: Vec<&str> = rels.collect();
        let ragignore = if rels.contains(&".ragignore") {
            Some(self.read(".ragignore")?)
        } else {
            None
        };
        let mut gitignores = Vec::new();
        if self.gitignore {
            for rel in &rels {
                let folder = if *rel == GITIGNORE {
                    Some("")
                } else {
                    rel.strip_suffix(GITIGNORE_BELOW)
                };
                if let Some(folder) = folder {
                    gitignores.push((folder.to_owned(), self.read(rel)?));
                }
            }
        }
        Ok(Rules::new(ragignore.as_deref(), &gitignores))
    }
}

/// Whether an object is offered, and if not, why: the same rules as a folder.
fn classify(rel: &str, meta: &Metadata, extra: &[String]) -> std::result::Result<Item, String> {
    if meta
        .content_type()
        .is_some_and(|kind| kind.starts_with(GOOGLE_NATIVE))
    {
        return Err(GOOGLE_NATIVE_REASON.to_owned());
    }
    let path = Path::new(rel);
    if kind_of(path).is_none() && !has_extension(path, extra) {
        return Err("unsupported type".to_owned());
    }
    let size = i64::try_from(meta.content_length()).unwrap_or(i64::MAX);
    if size > MAX_OBJECT_BYTES {
        return Err(format!(
            "larger than {} MiB",
            MAX_OBJECT_BYTES / (1024 * 1024)
        ));
    }
    Ok(Item {
        rel: rel.to_owned(),
        size,
        mark: mark_of(meta),
    })
}

/// Whether a path has a part that starts with a dot: the folder source leaves those out.
fn is_hidden(rel: &str) -> bool {
    rel.split('/').any(|part| part.starts_with('.'))
}

/// The change mark: the ETag (S3, Azure), else the MD5 (Drive), else the modification time.
/// Empty when the service says none of them; the sync then decides by content.
fn mark_of(meta: &Metadata) -> String {
    meta.etag()
        .map(str::to_owned)
        .or_else(|| meta.content_md5().map(|md5| format!("md5:{md5}")))
        .or_else(|| meta.last_modified().map(|time| time.to_string()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use opendal::services;

    fn drive() -> Remote {
        Remote::Gdrive {
            folder: "docs".into(),
            access_token_env: None,
        }
    }

    /// A source over the in-memory service, holding `files`.
    fn memory(files: &[(&str, Vec<u8>)]) -> RemoteSource {
        let operator = Operator::new(services::Memory::default()).expect("memory service");
        let source = RemoteSource::from_parts(operator, &drive(), Vec::new()).expect("runtime");
        for (path, bytes) in files {
            source
                .run(source.operator.write(path, bytes.clone()))
                .expect("write in memory");
        }
        source
    }

    #[test]
    fn lists_supported_files_in_order_and_skips_the_rest() {
        let source = memory(&[
            ("b.txt", b"two".to_vec()),
            ("sub/a.md", b"one".to_vec()),
            ("pic.png", b"img".to_vec()),
        ]);
        let listing = source.list().expect("list");
        let rels: Vec<&str> = listing.items.iter().map(|i| i.rel.as_str()).collect();
        assert_eq!(rels, ["b.txt", "sub/a.md"]);
        assert_eq!(listing.items[1].size, 3);
        assert_eq!(
            listing.skipped,
            vec![("pic.png".to_owned(), "unsupported type".to_owned())]
        );
    }

    #[test]
    fn the_folder_rules_apply_to_the_objects_and_gitignore_only_when_asked() {
        let files: [(&str, Vec<u8>); 6] = [
            (".ragignore", b"drafts/\n".to_vec()),
            ("drafts/d.md", b"d".to_vec()),
            ("node_modules/n.md", b"n".to_vec()),
            ("keep.md", b"k".to_vec()),
            ("sub/.gitignore", b"skip.md\n".to_vec()),
            ("sub/skip.md", b"s".to_vec()),
        ];
        let rels_of = |source: &RemoteSource| -> Vec<String> {
            source
                .list()
                .unwrap()
                .items
                .into_iter()
                .map(|item| item.rel)
                .collect()
        };
        let plain = memory(&files);
        assert_eq!(rels_of(&plain), ["keep.md", "sub/skip.md"]);
        let honouring = memory(&files).with_gitignore(true);
        assert_eq!(rels_of(&honouring), ["keep.md"]);
    }

    #[test]
    fn a_google_native_file_is_skipped_with_its_reason() {
        // The in-memory service keeps no content type, so the object is classified directly.
        let mut builder = opendal::MetadataBuilder::file(1);
        builder.content_type("application/vnd.google-apps.document");
        let meta = builder.build();
        assert_eq!(
            classify("doc", &meta, &[]).err(),
            Some(GOOGLE_NATIVE_REASON.to_owned())
        );
    }

    #[test]
    fn reads_the_bytes_of_one_object() {
        let source = memory(&[("a.md", b"hello".to_vec())]);
        assert_eq!(source.read("a.md").expect("read"), b"hello");
    }

    #[test]
    fn an_object_over_the_limit_is_skipped_by_its_size() {
        let big = vec![0u8; usize::try_from(MAX_OBJECT_BYTES).expect("fits") + 1];
        let source = memory(&[("big.txt", big), ("small.txt", b"x".to_vec())]);
        let listing = source.list().expect("list");
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].rel, "small.txt");
        assert_eq!(listing.skipped[0].0, "big.txt");
        assert!(listing.skipped[0].1.starts_with("larger than 64 MiB"));
    }

    #[test]
    fn addresses_carry_the_place_and_no_credentials() {
        let s3 = Remote::S3 {
            bucket: "notes".into(),
            prefix: Some("/team/".into()),
            region: None,
            endpoint: None,
            access_key_env: None,
            secret_key_env: None,
            session_token_env: None,
        };
        let source = memory(&[]);
        let s3_source =
            RemoteSource::from_parts(source.operator.clone(), &s3, Vec::new()).expect("runtime");
        assert_eq!(s3_source.address("a/b.md"), "s3://notes/team/a/b.md");
        assert_eq!(source.address("a.md"), "gdrive://docs/a.md");
    }

    #[test]
    fn a_key_without_prefix_is_the_path_itself() {
        assert_eq!(key(None, "a.md"), "a.md");
        assert_eq!(key(Some("/"), "a.md"), "a.md");
        assert_eq!(key(Some("x/"), "a.md"), "x/a.md");
    }
}
