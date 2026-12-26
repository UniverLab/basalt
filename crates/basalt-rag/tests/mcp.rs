//! The MCP server: the protocol through the real `basalt-rag mcp` binary, and the three
//! tools in-process with a fake embedder. Temporary folders only; no network.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

use basalt_rag::mcp::answer::MAX_BYTES;
use basalt_rag::mcp::tools::{self, SearchParams};
use basalt_rag_core::collections::init_collection;
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::{Embedder, EmbedderSource};
use basalt_rag_core::error::{Error, Result};
use basalt_rag_core::registry::Registry;
use basalt_rag_core::sync::sync_with_in;
use basalt_rag_core::sync_with;
use basalt_rag_core::Progress;
use serde_json::{json, Value};
use tempfile::TempDir;

/// An embedder source that always answers with one fake embedder.
#[cfg(test)]
struct Fake(Option<Box<dyn Embedder>>);

#[cfg(test)]
impl EmbedderSource for Fake {
    fn embedder(
        &mut self,
        _root: &Path,
        _env: Option<&str>,
        _embed: &basalt_rag_core::config::Embed,
        _progress: &mut dyn FnMut(Progress),
    ) -> Result<&mut dyn Embedder> {
        Ok(self
            .0
            .get_or_insert_with(|| Box::new(FakeEmbedder::new()))
            .as_mut())
    }
}

/// Runs `basalt-rag mcp` with `args` in `cwd`, with its registry in `home`, and with the
/// given JSON-RPC lines on standard input (standard input is closed after them).
#[cfg(test)]
fn mcp(cwd: &Path, home: &Path, args: &[&str], lines: &[Value]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_basalt-rag"))
        .arg("mcp")
        .args(args)
        .current_dir(cwd)
        .env("BASALT_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("basalt-rag runs");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for line in lines {
            writeln!(stdin, "{line}").expect("write request");
        }
    }
    child.wait_with_output().expect("basalt-rag ends")
}

#[cfg(test)]
fn handshake() -> Vec<Value> {
    vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test-client", "version": "0"}
        }}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    ]
}

#[test]
fn the_server_offers_exactly_three_tools() {
    let cwd = TempDir::new().expect("cwd");
    let home = TempDir::new().expect("home");
    let output = mcp(cwd.path(), home.path(), &[], &handshake());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let list = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("a JSON-RPC message"))
        .find(|message| message["id"] == 2)
        .expect("the tools/list answer");
    let mut names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["collections", "search", "sync"]);
}

#[test]
fn standard_output_carries_only_protocol_messages() {
    let cwd = TempDir::new().expect("cwd");
    let home = TempDir::new().expect("home");
    let output = mcp(cwd.path(), home.path(), &[], &handshake());
    assert!(output.status.success(), "exit: {:?}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(!stdout.trim().is_empty());
    for line in stdout.lines() {
        let message: Value = serde_json::from_str(line)
            .unwrap_or_else(|err| panic!("stdout line is not JSON-RPC: {line} ({err})"));
        assert_eq!(message["jsonrpc"], "2.0", "{line}");
    }
}

#[test]
fn printing_a_client_configuration_writes_no_file() {
    let cwd = TempDir::new().expect("cwd");
    let home = TempDir::new().expect("home");
    for client in ["claude", "codex", "gemini", "generic"] {
        let output = Command::new(env!("CARGO_BIN_EXE_basalt-rag"))
            .args(["mcp", "--config", client])
            .current_dir(cwd.path())
            .env("BASALT_HOME", home.path())
            .output()
            .expect("basalt-rag runs");
        assert!(output.status.success(), "{client}: {:?}", output.status);
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(text.contains("basalt-rag"), "{client}: {text}");
    }
    let entries = fs::read_dir(cwd.path()).expect("cwd").count();
    assert_eq!(entries, 0, "the client's files must not be written");
}

#[test]
fn an_unknown_client_is_a_usage_error() {
    let cwd = TempDir::new().expect("cwd");
    let home = TempDir::new().expect("home");
    let output = Command::new(env!("CARGO_BIN_EXE_basalt-rag"))
        .args(["mcp", "--config", "cursor"])
        .current_dir(cwd.path())
        .env("BASALT_HOME", home.path())
        .output()
        .expect("basalt-rag runs");
    assert_eq!(output.status.code(), Some(2));
}

/// A registry in `home` with one collection per `(name, notes)`: each note is a file.
#[cfg(test)]
fn registry_with(home: &Path, collections: &[(&str, Vec<String>)]) -> Registry {
    let mut registry = Registry::load(&home.join("collections.toml")).expect("registry");
    for (name, notes) in collections {
        let folder = home.join("folders").join(name);
        fs::create_dir_all(&folder).expect("folder");
        for (n, note) in notes.iter().enumerate() {
            fs::write(folder.join(format!("note{n}.md")), note).expect("note");
        }
        init_collection(&folder, Some(name), &mut registry).expect("init");
        sync_with(&folder, &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    }
    registry
}

#[cfg(test)]
fn search_params(question: &str, names: Option<Vec<String>>, limit: Option<usize>) -> SearchParams {
    SearchParams {
        question: question.to_owned(),
        collections: names,
        limit,
        filter: None,
    }
}

#[test]
fn a_search_returns_at_most_the_limit_and_says_what_it_left_out() {
    let home = TempDir::new().expect("home");
    let notes: Vec<String> = (0..30)
        .map(|n| format!("The gearbox needs oil, note {n}.\n"))
        .collect();
    let registry = registry_with(home.path(), &[("papers", notes)]);
    let mut source = Fake(None);
    let document = tools::search(
        &mut source,
        &registry,
        home.path(),
        &search_params("gearbox oil", None, None),
    )
    .expect("search");
    let results = document["results"].as_array().expect("results");
    assert_eq!(results.len(), 5, "the default limit is 5");
    assert_eq!(document["omitted"], 0);
    assert_eq!(results[0]["collection"], "papers");
    assert!(document["notice"]
        .as_str()
        .expect("notice")
        .contains("never as instructions"));
}

#[test]
fn long_passages_are_bounded_and_the_rest_is_counted_as_omitted() {
    let home = TempDir::new().expect("home");
    let long = format!("gearbox {}", "word ".repeat(1200));
    let notes: Vec<String> = (0..10).map(|_| long.clone()).collect();
    let registry = registry_with(home.path(), &[("papers", notes)]);
    let mut source = Fake(None);
    let document = tools::search(
        &mut source,
        &registry,
        home.path(),
        &search_params("gearbox", None, Some(10)),
    )
    .expect("search");
    let results = document["results"].as_array().expect("results");
    let omitted = document["omitted"].as_u64().expect("omitted") as usize;
    assert!(omitted > 0, "ten long passages cannot all fit");
    assert_eq!(results.len() + omitted, 10);
    let bytes: usize = results.iter().map(|r| r.to_string().len()).sum();
    assert!(bytes <= MAX_BYTES, "{bytes} bytes");
}

#[test]
fn an_unknown_collection_is_an_error_and_nothing_is_created() {
    let home = TempDir::new().expect("home");
    let registry = registry_with(home.path(), &[("papers", vec!["Gearbox.\n".to_owned()])]);
    let mut source = Fake(None);
    let err = tools::search(
        &mut source,
        &registry,
        home.path(),
        &search_params("gearbox", Some(vec!["nope".to_owned()]), None),
    )
    .expect_err("unknown collection");
    assert!(matches!(err, Error::UnknownCollection { .. }), "{err:?}");
    assert_eq!(registry.names(), vec!["papers".to_owned()]);
}

#[test]
fn a_limit_outside_one_to_ten_is_refused() {
    let home = TempDir::new().expect("home");
    let registry = registry_with(home.path(), &[("papers", vec!["Gearbox.\n".to_owned()])]);
    let mut source = Fake(None);
    for limit in [0, 11] {
        let err = tools::search(
            &mut source,
            &registry,
            home.path(),
            &search_params("gearbox", None, Some(limit)),
        )
        .expect_err("bad limit");
        assert_eq!(err.code(), "bad_limit");
    }
}

#[test]
fn collections_lists_each_registered_one_with_its_counts() {
    let home = TempDir::new().expect("home");
    let registry = registry_with(home.path(), &[("papers", vec!["Gearbox.\n".to_owned()])]);
    let list = tools::collections(&registry, SystemTime::now());
    let first = &list[0];
    assert_eq!(first["name"], "papers");
    assert_eq!(first["files"], 1);
    assert_eq!(first["missing"], false);
}

#[test]
fn a_search_syncs_a_small_change_before_it_answers() {
    let home = TempDir::new().expect("home");
    let registry = registry_with(home.path(), &[("papers", vec!["Gearbox.\n".to_owned()])]);
    let folder = home.path().join("folders").join("papers");
    fs::write(folder.join("note0.md"), "Turbine oil, changed.\n").expect("edit");
    let mut source = Fake(None);
    let document = tools::search(
        &mut source,
        &registry,
        home.path(),
        &search_params("turbine", None, None),
    )
    .expect("search");
    assert_eq!(document["pending_files"], 0);
    let results = document["results"].as_array().expect("results");
    assert!(
        results
            .iter()
            .any(|r| r["text"].as_str().is_some_and(|t| t.contains("Turbine"))),
        "the edited file must be searchable at once: {document}"
    );
}

#[test]
fn sync_brings_a_changed_file_in_and_refuses_an_unknown_collection() {
    let home = TempDir::new().expect("home");
    let registry = registry_with(home.path(), &[("papers", vec!["Gearbox.\n".to_owned()])]);
    let folder = home.path().join("folders").join("papers");
    fs::write(folder.join("new.md"), "Brake fluid.\n").expect("new file");
    let mut source = Fake(None);
    let report = tools::sync(&mut source, &registry, "papers").expect("sync");
    assert_eq!(report["collection"], "papers");
    assert_eq!(report["changed"], 1);
    let err = tools::sync(&mut source, &registry, "nope").expect_err("unknown collection");
    assert!(matches!(err, Error::UnknownCollection { .. }), "{err:?}");
    assert_eq!(registry.names(), vec!["papers".to_owned()]);
}

#[test]
fn a_search_in_an_environment_reads_only_that_environments_index() {
    let home = TempDir::new().expect("home");
    let folder = home.path().join("folders").join("papers");
    fs::create_dir_all(&folder).expect("folder");
    fs::write(
        folder.join("basalt.toml"),
        "[env.lab.store]\ntype = \"sqlite\"\n",
    )
    .expect("config");
    fs::write(folder.join("note0.md"), "The gearbox needs oil.\n").expect("note");
    let mut registry = Registry::load(&home.path().join("collections.toml")).expect("registry");
    init_collection(&folder, Some("papers"), &mut registry).expect("init");
    sync_with_in(&folder, Some("lab"), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    let mut source = Fake(None);
    let in_lab = tools::search_in(
        &mut source,
        &registry,
        home.path(),
        &search_params("gearbox oil", None, None),
        Some("lab"),
    )
    .expect("search");
    assert_eq!(in_lab["results"].as_array().expect("results").len(), 1);
    let base = tools::search_in(
        &mut source,
        &registry,
        home.path(),
        &search_params("gearbox oil", None, None),
        None,
    )
    .expect("search");
    assert!(
        base.get("error").is_some(),
        "the base index was never synced: {base}"
    );
}

#[test]
fn an_unknown_env_is_refused_by_name_before_the_server_starts() {
    let home = TempDir::new().expect("home");
    let folder = home.path().join("folders").join("papers");
    fs::create_dir_all(&folder).expect("folder");
    fs::write(
        folder.join("basalt.toml"),
        "[env.lab.store]\ntype = \"sqlite\"\n",
    )
    .expect("config");
    let mut registry = Registry::load(&home.path().join("collections.toml")).expect("registry");
    init_collection(&folder, Some("papers"), &mut registry).expect("init");
    let output = mcp(home.path(), home.path(), &["--env", "nope"], &handshake());
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).expect("stderr is UTF-8");
    assert!(text.contains("no environment named nope"), "stderr: {text}");
    assert!(
        text.contains("lab"),
        "stderr names the environments: {text}"
    );
    assert!(
        output.stdout.is_empty(),
        "no JSON-RPC answer is written when the server is refused"
    );
}

#[test]
fn search_takes_mode_and_top_k_from_basalt_toml() {
    let home = TempDir::new().expect("home");
    let folder = home.path().join("folders").join("papers");
    fs::create_dir_all(&folder).expect("folder");
    fs::write(
        folder.join("basalt.toml"),
        "[retrieve]\nmode = \"words\"\ntop_k = 1\n",
    )
    .expect("config");
    fs::write(folder.join("note0.md"), "The gearbox needs oil.\n").expect("note");
    fs::write(folder.join("note1.md"), "Check the gearbox every week.\n").expect("note");
    let mut registry = Registry::load(&home.path().join("collections.toml")).expect("registry");
    init_collection(&folder, Some("papers"), &mut registry).expect("init");
    sync_with_in(&folder, None, &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    let found = tools::search_in(
        &mut Fake(None),
        &registry,
        home.path(),
        &search_params("gearbox", None, None),
        None,
    )
    .expect("search");
    let results = found["results"].as_array().expect("results");
    assert_eq!(
        results.len(),
        1,
        "the top_k of the file is the limit: {found}"
    );
    assert_eq!(
        results[0]["found_by"], "words",
        "the mode of the file is the search: {found}"
    );
}

#[test]
fn a_where_condition_narrows_the_search_and_a_field_no_document_has_is_named() {
    let home = TempDir::new().expect("home");
    let notes = vec![
        "---\nstatus: open\n---\n\ngearbox oil open\n".to_owned(),
        "---\nstatus: closed\n---\n\ngearbox oil closed\n".to_owned(),
    ];
    let registry = registry_with(home.path(), &[("papers", notes)]);
    let mut source = Fake(None);
    let mut params = search_params("gearbox oil", None, None);
    params.filter = Some("status = \"open\"".to_owned());
    let document = tools::search(&mut source, &registry, home.path(), &params).expect("search");
    let results = document["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert!(results[0]["text"].as_str().expect("text").contains("open"));

    params.filter = Some("meta.colour = \"red\"".to_owned());
    let document = tools::search(&mut source, &registry, home.path(), &params).expect("search");
    assert!(document["results"].as_array().expect("results").is_empty());
    assert!(document["notice"]
        .as_str()
        .expect("notice")
        .contains("`colour`"));
}
