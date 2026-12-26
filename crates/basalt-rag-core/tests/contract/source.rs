//! The `Source` contract suite.

#![cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::thread;

use basalt_rag_core::config::{Config, Remote};
use basalt_rag_core::contract::Source;
use basalt_rag_core::remote::RemoteSource;
use basalt_rag_core::scan::LocalFolder;
use opendal::{services, Operator};
use tempfile::TempDir;

/// Writes a small folder: two supported files, one unsupported file and one hidden file.
pub fn folder(root: &Path) {
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a.md"), "# A\n\nalpha\n").unwrap();
    fs::write(root.join("sub/b.txt"), "beta\n").unwrap();
    fs::write(root.join("pic.png"), [0_u8, 1, 2]).unwrap();
    fs::write(root.join(".hidden.md"), "secret\n").unwrap();
}

/// Runs the `Source` contract against `source`, which must list the folder from [`folder`].
pub fn check_source(source: &dyn Source, root: &Path) {
    check_source_with(source, root, true);
}

/// Like [`check_source`]. `marked` says whether the service gives every item a change mark:
/// a service that gives none (opendal's memory service) has items with an empty mark, and
/// their content decides a change instead.
pub fn check_source_with(source: &dyn Source, root: &Path, marked: bool) {
    let listing = source.list().unwrap();
    let rels: Vec<&str> = listing.items.iter().map(|item| item.rel.as_str()).collect();
    assert_eq!(rels, ["a.md", "sub/b.txt"]);
    for item in &listing.items {
        assert!(
            !marked || !item.mark.is_empty(),
            "every item carries a change mark"
        );
        let bytes = source.read(&item.rel).unwrap();
        assert_eq!(i64::try_from(bytes.len()).unwrap(), item.size);
        assert_eq!(bytes, fs::read(root.join(&item.rel)).unwrap());
    }
    assert_eq!(
        listing.skipped,
        [("pic.png".to_owned(), "unsupported type".to_owned())]
    );
    assert!(source.read("missing.md").is_err());
    // Listing twice gives the same items, so the paths are stable.
    assert_eq!(source.list().unwrap(), listing);
}

#[test]
fn the_local_folder_meets_the_source_contract() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let config = Config::default();
    check_source(&LocalFolder::new(dir.path(), &config.source), dir.path());
}

/// The remote source over opendal's in-memory service, holding the files of [`folder`].
#[test]
fn the_remote_source_over_memory_meets_the_source_contract() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let operator = Operator::new(services::Memory::default()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for rel in ["a.md", "sub/b.txt", "pic.png", ".hidden.md"] {
        let bytes = fs::read(dir.path().join(rel)).unwrap();
        runtime.block_on(operator.write(rel, bytes)).unwrap();
    }
    let remote = Remote::Gdrive {
        folder: "docs".into(),
        access_token_env: None,
    };
    let source = RemoteSource::over(operator, &remote).unwrap();
    check_source_with(&source, dir.path(), false);
    assert_eq!(
        source.uri("sub/b.txt").as_deref(),
        Some("gdrive://docs/sub/b.txt")
    );
}

/// The objects of [`folder`] that a remote service holds, with their bytes.
fn served(root: &Path) -> Vec<(String, Vec<u8>)> {
    ["a.md", "sub/b.txt", "pic.png", ".hidden.md"]
        .iter()
        .map(|rel| ((*rel).to_owned(), fs::read(root.join(rel)).unwrap()))
        .collect()
}

/// The two services whose list and read calls a local fake answers.
#[derive(Clone, Copy)]
enum Service {
    S3,
    Azure,
}

/// Starts a fake S3 or Azure Blob service on a free local port and returns its address. It
/// answers the listing and reads of `objects`; its thread ends with the test process.
fn serve(service: Service, objects: Vec<(String, Vec<u8>)>) -> String {
    start(service, objects, false)
}

/// Like [`serve`], but the first listing page says there is more and the request for the
/// next page fails with HTTP 500.
fn serve_failing_second_page(service: Service, objects: Vec<(String, Vec<u8>)>) -> String {
    start(service, objects, true)
}

fn start(service: Service, objects: Vec<(String, Vec<u8>)>, fail_second_page: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            answer(stream, service, &objects, fail_second_page);
        }
    });
    address
}

/// Whether a query asks for a later page: a non-empty continuation token (S3) or marker (Azure).
fn asks_next_page(query: &str) -> bool {
    query.split('&').any(|pair| {
        pair.split_once('=').is_some_and(|(key, value)| {
            matches!(key, "continuation-token" | "marker") && !value.is_empty()
        })
    })
}

/// Answers one request and closes the connection.
fn answer(
    mut stream: TcpStream,
    service: Service,
    objects: &[(String, Vec<u8>)],
    fail_second_page: bool,
) {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let target = text.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (container, list_query) = match service {
        Service::S3 => ("bucket", "list-type=2"),
        Service::Azure => ("container", "comp=list"),
    };
    let prefix = format!("/{container}/");
    if path == format!("/{container}") && query.contains(list_query) {
        if fail_second_page && asks_next_page(query) {
            return respond(stream, "500 Internal Server Error", &[], b"");
        }
        let body = listing(service, container, objects, fail_second_page);
        return respond(stream, "200 OK", &[], body.as_bytes());
    }
    match path
        .strip_prefix(&prefix)
        .and_then(|key| objects.iter().find(|(name, _)| name == key))
    {
        Some((_, bytes)) => respond(stream, "200 OK", &[("ETag", etag(bytes))], bytes),
        None => respond(stream, "404 Not Found", &[], b""),
    }
}

/// The change mark a fake object carries: its length, quoted as an ETag is.
fn etag(bytes: &[u8]) -> String {
    format!("\"{}\"", bytes.len())
}

/// The XML listing of `objects`, in the shape S3 (ListObjectsV2) or Azure (List Blobs) answers.
/// With `more`, the page says that a next page follows.
fn listing(service: Service, container: &str, objects: &[(String, Vec<u8>)], more: bool) -> String {
    match service {
        Service::S3 => {
            let items: String = objects
                .iter()
                .map(|(key, bytes)| {
                    format!(
                        "<Contents><Key>{key}</Key><LastModified>2024-01-01T00:00:00.000Z</LastModified><ETag>{}</ETag><Size>{}</Size></Contents>",
                        etag(bytes),
                        bytes.len()
                    )
                })
                .collect();
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult><Name>{container}</Name><Prefix></Prefix><KeyCount>{}</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>{more}</IsTruncated>{}{items}</ListBucketResult>",
                objects.len(),
                if more { "<NextContinuationToken>page-2</NextContinuationToken>" } else { "" }
            )
        }
        Service::Azure => {
            let items: String = objects
                .iter()
                .map(|(key, bytes)| {
                    format!(
                        "<Blob><Name>{key}</Name><Properties><Last-Modified>Mon, 01 Jan 2024 00:00:00 GMT</Last-Modified><Etag>{}</Etag><Content-Length>{}</Content-Length></Properties></Blob>",
                        etag(bytes),
                        bytes.len()
                    )
                })
                .collect();
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><EnumerationResults ContainerName=\"{container}\"><Blobs>{items}</Blobs>{}</EnumerationResults>",
                if more { "<NextMarker>page-2</NextMarker>" } else { "<NextMarker/>" }
            )
        }
    }
}

/// Writes one HTTP/1.1 response and closes the connection.
fn respond(mut stream: TcpStream, status: &str, headers: &[(&str, String)], body: &[u8]) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    head += "\r\n";
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// The S3 source, through its configured builder, against a local server: the contract holds.
#[test]
fn the_s3_source_over_a_local_server_meets_the_source_contract() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let remote = Remote::S3 {
        bucket: "bucket".into(),
        prefix: None,
        region: Some("us-east-1".into()),
        endpoint: Some(serve(Service::S3, served(dir.path()))),
        access_key_env: None,
        secret_key_env: None,
        session_token_env: None,
    };
    let env = |name: &str| Some(format!("test-value-of-{name}"));
    let source = RemoteSource::new(&remote, &env).unwrap();
    check_source(&source, dir.path());
    assert_eq!(
        source.uri("sub/b.txt").as_deref(),
        Some("s3://bucket/sub/b.txt")
    );
}

/// The Azure Blob source over a local server. The operator is built with the endpoint here,
/// because the `azblob` settings name no endpoint; the contract is the same.
#[test]
fn the_azure_source_over_a_local_server_meets_the_source_contract() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let address = serve(Service::Azure, served(dir.path()));
    let builder = services::Azblob::default()
        .account_name("account")
        .container("container")
        .endpoint(&address)
        .sas_token("sv=2024-01-01&sig=test");
    let operator = Operator::new(builder).unwrap();
    let remote = Remote::Azblob {
        account: "account".into(),
        container: "container".into(),
        endpoint: None,
        prefix: None,
        account_key_env: None,
        sas_token_env: None,
    };
    let source = RemoteSource::over(operator, &remote).unwrap();
    check_source(&source, dir.path());
    assert_eq!(
        source.uri("sub/b.txt").as_deref(),
        Some("azblob://account/container/sub/b.txt")
    );
}

/// A listing whose second page fails is an error, not a shorter listing: an object that was
/// not listed would otherwise leave the index.
#[test]
fn an_s3_listing_that_fails_on_a_later_page_is_an_error() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let remote = Remote::S3 {
        bucket: "bucket".into(),
        prefix: None,
        region: Some("us-east-1".into()),
        endpoint: Some(serve_failing_second_page(Service::S3, served(dir.path()))),
        access_key_env: None,
        secret_key_env: None,
        session_token_env: None,
    };
    let env = |name: &str| Some(format!("test-value-of-{name}"));
    let source = RemoteSource::new(&remote, &env).unwrap();
    assert!(
        source.list().is_err(),
        "a failed page must fail the listing"
    );
}

/// The same for Azure Blob: a failed later page fails the listing and removes nothing.
#[test]
fn an_azure_listing_that_fails_on_a_later_page_is_an_error() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let address = serve_failing_second_page(Service::Azure, served(dir.path()));
    let builder = services::Azblob::default()
        .account_name("account")
        .container("container")
        .endpoint(&address)
        .sas_token("sv=2024-01-01&sig=test");
    let operator = Operator::new(builder).unwrap();
    let remote = Remote::Azblob {
        account: "account".into(),
        container: "container".into(),
        endpoint: None,
        prefix: None,
        account_key_env: None,
        sas_token_env: None,
    };
    let source = RemoteSource::over(operator, &remote).unwrap();
    assert!(
        source.list().is_err(),
        "a failed page must fail the listing"
    );
}
