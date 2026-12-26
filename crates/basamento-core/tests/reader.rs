//! The PDF reader setting: `[parse] pdf` and `[parse.readers]`. The custom readers are small
//! shell scripts written by these tests, in a folder of their own; no real PDF tool runs and the
//! built-in readers are not used.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use basamento_core::commands_consent;
use basamento_core::config;
use basamento_core::config::render;
use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::embed::Embedder;
use basamento_core::eval::QA_FILE;
use basamento_core::matrix::{self, grid, Deps};
use basamento_core::prompt::Answer;
use basamento_core::{init, query, sync_with, Mode, SyncReport};
use tempfile::TempDir;
use toml::Value;

/// Result of a test step: the error is the message, so a failure names the step.
type Step<T> = Result<T, String>;

/// Names the step that failed in the message of its error.
fn at<T, E: Display>(result: Result<T, E>, step: &str) -> Step<T> {
    result.map_err(|err| format!("{step}: {err}"))
}

/// Tests that consent to commands change `HOME`, where the consent record lives; they run one
/// at a time.
static HOME_LOCK: Mutex<()> = Mutex::new(());

/// Points `HOME` at `home` for the life of the guard.
fn use_home(home: &Path) -> MutexGuard<'static, ()> {
    let guard = HOME_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    std::env::set_var("HOME", home);
    guard
}

/// A collection in a temp folder, with `basamento.toml` replaced by `settings`.
fn collection(settings: &str) -> Step<TempDir> {
    let dir = at(TempDir::new(), "temp dir")?;
    at(init(dir.path()), "init")?;
    at(
        fs::write(dir.path().join("basamento.toml"), settings),
        "write basamento.toml",
    )?;
    Ok(dir)
}

/// Writes an executable script into `scripts` and returns its absolute path.
fn script(scripts: &Path, name: &str, body: &str) -> Step<String> {
    use std::os::unix::fs::PermissionsExt;
    let path = scripts.join(name);
    at(
        fs::write(&path, format!("#!/bin/sh\n{body}\n")),
        "write script",
    )?;
    at(
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)),
        "chmod",
    )?;
    Ok(path.to_string_lossy().into_owned())
}

/// A `[parse]` section that reads PDFs with the shell script `path`, given `extra` arguments.
fn reader_settings(name: &str, path: &str, extra: &[&str]) -> String {
    let mut argv = vec!["sh".to_owned(), path.to_owned(), "{input}".to_owned()];
    argv.extend(extra.iter().map(|arg| (*arg).to_owned()));
    let list: Vec<String> = argv.iter().map(|arg| format!("\"{arg}\"")).collect();
    format!(
        "[parse]\npdf = \"{name}\"\n[parse.readers]\n{name} = [{}]\n",
        list.join(", ")
    )
}

fn sync(root: &Path) -> Step<SyncReport> {
    at(
        sync_with(root, &mut FakeEmbedder::new(), &mut |_| {}),
        "sync",
    )
}

/// Confirms the commands of the collection at `root`, as `sync --yes` does.
fn confirm(root: &Path) -> Step<()> {
    let parse = at(config::load(root), "config")?.parse;
    at(commands_consent::confirm(root, &parse), "confirm")
}

/// Number of lines a run appended to `log`.
fn runs(log: &Path) -> usize {
    fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

/// Whether a words search for `word` finds anything in `root`.
fn finds(root: &Path, word: &str) -> Step<bool> {
    let hits = at(query(root, word, Mode::Words, 5, None), "query")?;
    Ok(!hits.is_empty())
}

#[test]
fn form_feeds_split_the_pages_so_results_cite_them() -> Step<()> {
    let scripts = at(TempDir::new(), "scripts")?;
    let home = at(TempDir::new(), "home")?;
    let _home = use_home(home.path());
    let body = r"printf 'alpha one\f beta two\f gamma three\n'";
    let reader = script(scripts.path(), "pages.sh", body)?;
    let root = collection(&reader_settings("pages", &reader, &[]))?;
    at(
        fs::write(root.path().join("doc.pdf"), b"not read by Basamento"),
        "write",
    )?;
    confirm(root.path())?;
    let report = sync(root.path())?;
    assert!(
        report.skipped.iter().all(|(path, _)| path != "doc.pdf"),
        "{:?}",
        report.skipped
    );
    let hits = at(query(root.path(), "gamma", Mode::Words, 5, None), "query")?;
    assert_eq!(hits.len(), 1);
    // The three pages are one short passage, so it cites the span from page 1 to page 3.
    assert_eq!(hits[0].entry.passage.page_start, Some(1));
    assert_eq!(hits[0].entry.passage.page_end, Some(3));
    Ok(())
}

#[test]
fn a_name_that_is_not_a_reader_is_refused_with_the_valid_names() -> Step<()> {
    let path = Path::new("basamento.toml");
    let text = "[parse]\npdf = \"nope\"\n[parse.readers]\npages = [\"tool\", \"{input}\"]\n";
    let Err(err) = config::read::parse(path, text) else {
        return Err("an unknown reader name must be refused".to_owned());
    };
    let message = err.to_string();
    assert!(message.contains("nope"), "{message}");
    assert!(message.contains("pdf-extract, lopdf, pages"), "{message}");
    let reserved = "[parse.readers]\nlopdf = [\"tool\"]\n";
    assert!(config::read::parse(path, reserved).is_err());
    let ok = at(
        config::read::parse(path, "[parse]\npdf = \"lopdf\"\n"),
        "built in",
    )?;
    assert_eq!(ok.base.parse.pdf.as_deref(), Some("lopdf"));
    Ok(())
}

#[test]
fn a_changed_command_reads_again_and_going_back_takes_the_cache() -> Step<()> {
    let scripts = at(TempDir::new(), "scripts")?;
    let home = at(TempDir::new(), "home")?;
    let _home = use_home(home.path());
    let log = scripts.path().join("log");
    let body = format!(
        "echo run >> '{}'\nprintf 'variant %s\\n' \"$2\"",
        log.display()
    );
    let reader = script(scripts.path(), "variant.sh", &body)?;
    let root = collection(&reader_settings("variant", &reader, &["alpha"]))?;
    at(fs::write(root.path().join("doc.pdf"), b"x"), "write")?;
    confirm(root.path())?;
    sync(root.path())?;
    assert_eq!(runs(&log), 1);
    assert!(finds(root.path(), "alpha")?);

    let changed = reader_settings("variant", &reader, &["beta"]);
    at(
        fs::write(root.path().join("basamento.toml"), changed),
        "write",
    )?;
    confirm(root.path())?;
    sync(root.path())?;
    assert_eq!(runs(&log), 2, "a changed command must read the PDF again");
    assert!(finds(root.path(), "beta")?);

    at(
        fs::write(
            root.path().join("basamento.toml"),
            reader_settings("variant", &reader, &["alpha"]),
        ),
        "write",
    )?;
    confirm(root.path())?;
    sync(root.path())?;
    assert_eq!(
        runs(&log),
        2,
        "going back to the first command is a cache hit"
    );
    assert!(finds(root.path(), "alpha")?);
    Ok(())
}

#[test]
fn confirm_all_records_each_command_set_and_asks_once() -> Step<()> {
    let scripts = at(TempDir::new(), "scripts")?;
    let home = at(TempDir::new(), "home")?;
    let _home = use_home(home.path());
    let reader = script(scripts.path(), "r.sh", "echo text")?;
    let root = collection("")?;
    let first = at(
        config::read::parse(
            Path::new("a.toml"),
            &reader_settings("first", &reader, &["1"]),
        ),
        "first",
    )?
    .base
    .parse;
    let second = at(
        config::read::parse(
            Path::new("a.toml"),
            &reader_settings("second", &reader, &["2"]),
        ),
        "second",
    )?
    .base
    .parse;
    let mut asked = 0;
    let refused =
        commands_consent::confirm_all(root.path(), &[&first, &second], false, &mut |_| {
            asked += 1;
            Answer::No
        });
    assert!(refused.is_err());
    assert_eq!(asked, 1, "one question for all of them");
    assert!(!commands_consent::is_confirmed(root.path(), &first));

    at(
        commands_consent::confirm_all(root.path(), &[&first, &second], false, &mut |_| {
            asked += 1;
            Answer::Yes
        }),
        "confirmed",
    )?;
    assert_eq!(asked, 2);
    assert!(commands_consent::is_confirmed(root.path(), &first));
    assert!(commands_consent::is_confirmed(root.path(), &second));
    Ok(())
}

#[test]
fn a_matrix_over_two_readers_gives_two_labelled_rows() -> Step<()> {
    let scripts = at(TempDir::new(), "scripts")?;
    let home = at(TempDir::new(), "home")?;
    let _home = use_home(home.path());
    let alpha = script(scripts.path(), "alpha.sh", "echo alpha words")?;
    let beta = script(scripts.path(), "beta.sh", "echo beta words")?;
    let settings = format!(
        "[parse]\npdf = \"alpha\"\n[parse.readers]\nalpha = [\"sh\", \"{alpha}\", \"{{input}}\"]\nbeta = [\"sh\", \"{beta}\", \"{{input}}\"]\n[eval.matrix]\n\"parse.pdf\" = [\"alpha\", \"beta\"]\n"
    );
    let root = collection(&settings)?;
    at(fs::write(root.path().join("doc.pdf"), b"x"), "write")?;
    let qa_source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/bilingual")
        .join(QA_FILE);
    at(fs::create_dir_all(root.path().join("eval")), "eval folder")?;
    at(fs::copy(&qa_source, root.path().join(QA_FILE)), "questions")?;
    let qa = at(fs::read_to_string(root.path().join(QA_FILE)), "questions")?;
    let values: BTreeMap<String, Vec<Value>> = BTreeMap::from([(
        "parse.pdf".to_owned(),
        vec![
            Value::String("alpha".to_owned()),
            Value::String("beta".to_owned()),
        ],
    )]);
    sync(root.path())?;
    let plan = at(matrix::plan(root.path(), None, &qa, &values, None), "plan")?;
    let mut embed = |_: &config::Embed| -> basamento_core::Result<Box<dyn Embedder>> {
        Ok(Box::new(FakeEmbedder::new()))
    };
    let mut rerank = |_: &config::Retrieve| -> basamento_core::Result<
        Option<Box<dyn basamento_core::rerank::Reranker>>,
    > { Ok(None) };
    let mut progress = |_: basamento_core::Progress| {};
    let deps = Deps {
        embedder: &mut embed,
        reranker: &mut rerank,
        progress: &mut progress,
        assume_yes: true,
        approve: &mut |_| Answer::NoTerminal,
    };
    let outcome = at(matrix::run(root.path(), None, &plan, 5, deps), "run")?;
    let labels: Vec<&str> = outcome.rows.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(labels.len(), 2, "{labels:?}");
    assert!(labels.contains(&"parse.pdf=alpha"), "{labels:?}");
    assert!(labels.contains(&"parse.pdf=beta"), "{labels:?}");
    Ok(())
}

#[test]
fn a_matrix_row_names_the_reader_even_when_the_matrix_does_not_vary_it() -> Step<()> {
    let base = at(
        config::read::parse(Path::new("basamento.toml"), "[parse]\npdf = \"lopdf\"\n"),
        "base",
    )?
    .base;
    let matrix = BTreeMap::from([(
        "parse.ocr".to_owned(),
        vec![
            Value::Array(Vec::new()),
            Value::Array(vec![Value::String("x".to_owned())]),
        ],
    )]);
    let found = at(
        grid::expand(Path::new("basamento.toml"), &base, &matrix),
        "expand",
    )?;
    assert_eq!(found.valid.len(), 2);
    for combo in &found.valid {
        let label = grid::combo_label(combo);
        assert!(label.ends_with("parse.pdf=lopdf"), "{label}");
    }
    let varied = BTreeMap::from([(
        "parse.pdf".to_owned(),
        vec![Value::String("pdf-extract".to_owned())],
    )]);
    let found = at(
        grid::expand(Path::new("basamento.toml"), &base, &varied),
        "expand",
    )?;
    let first = found.valid.first().ok_or("no combination")?;
    assert_eq!(grid::combo_label(first), "parse.pdf=pdf-extract");
    Ok(())
}

#[test]
fn the_json_names_the_reader_in_use() -> Step<()> {
    let value = at(render::json(&config::Config::default()), "json")?;
    assert_eq!(value["parse"]["pdf"], "pdf-extract");
    Ok(())
}

#[test]
fn a_custom_reader_with_no_text_sends_the_pdf_to_ocr() -> Step<()> {
    let scripts = at(TempDir::new(), "scripts")?;
    let home = at(TempDir::new(), "home")?;
    let _home = use_home(home.path());
    let reader = script(scripts.path(), "empty.sh", "true")?;
    let ocr = script(scripts.path(), "ocr.sh", r"printf 'zebra scanned words\n'")?;
    let settings = format!(
        "[parse]\npdf = \"blank\"\nocr = [\"sh\", \"{ocr}\", \"{{input}}\"]\n\
         [parse.readers]\nblank = [\"sh\", \"{reader}\", \"{{input}}\"]\n"
    );
    let root = collection(&settings)?;
    at(
        fs::write(root.path().join("scan.pdf"), b"not read by Basamento"),
        "write",
    )?;
    confirm(root.path())?;
    let report = sync(root.path())?;
    assert!(
        report.skipped.iter().all(|(path, _)| path != "scan.pdf"),
        "{:?}",
        report.skipped
    );
    assert!(finds(root.path(), "zebra")?, "OCR text was not indexed");
    Ok(())
}
