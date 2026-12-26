//! Commands of `[parse]` in `sync`: a file read by a command, the limits that stop a command,
//! confirmation before anything runs, and OCR of PDF pages with no text. The commands are small
//! shell scripts written by these tests, in a folder of their own; no real OCR program runs.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use basamento_core::commands_consent;
use basamento_core::config;
use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::pdf::child::PdfRunner;
use basamento_core::prompt::Answer;
use basamento_core::{init, query, sync_with_runner, Mode, SyncReport};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object, Stream};
use tempfile::TempDir;

/// The `basamento` binary, which reads PDFs as a child process.
const BIN: &str = env!("CARGO_BIN_EXE_basamento");

/// Tests that consent to commands change `HOME`, where the consent record lives; they run one
/// at a time.
static HOME_LOCK: Mutex<()> = Mutex::new(());

/// Points `HOME` at `home` for the life of the guard.
#[cfg(test)]
fn use_home(home: &Path) -> MutexGuard<'static, ()> {
    let guard = HOME_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    std::env::set_var("HOME", home);
    guard
}

#[cfg(test)]
fn runner() -> PdfRunner {
    PdfRunner {
        program: PathBuf::from(BIN),
        args: vec!["internal-pdf-extract".to_owned()],
        timeout: Duration::from_secs(30),
    }
}

/// A collection in a temp folder, with `basamento.toml` replaced by `settings`.
#[cfg(test)]
fn collection(settings: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    fs::write(dir.path().join("basamento.toml"), settings).expect("write basamento.toml");
    dir
}

/// Writes an executable script into `scripts` and returns its absolute path.
#[cfg(test)]
fn script(scripts: &Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = scripts.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
fn sync(root: &Path) -> SyncReport {
    sync_with_runner(root, &mut FakeEmbedder::new(), &mut |_| {}, &runner()).expect("sync")
}

/// The reason a file was left out, if it was.
#[cfg(test)]
fn skipped_reason<'a>(report: &'a SyncReport, file: &str) -> Option<&'a str> {
    report
        .skipped
        .iter()
        .find(|(path, _)| path == file)
        .map(|(_, reason)| reason.as_str())
}

/// Confirms the commands of the collection at `root`, as `sync --yes` does.
#[cfg(test)]
fn confirm(root: &Path) {
    let parse = config::load(root).expect("config").parse;
    commands_consent::confirm(root, &parse).expect("confirm");
}

/// A `[parse.commands]` section that reads `.rst` files with `program` and `args`.
#[cfg(test)]
fn rst_settings(program: &str, args: &[String]) -> String {
    let list: Vec<String> = std::iter::once(program.to_owned())
        .chain(args.iter().cloned())
        .map(|arg| format!("\"{arg}\""))
        .collect();
    format!("[parse]\n[parse.commands]\nrst = [{}]\n", list.join(", "))
}

#[test]
fn a_command_turns_a_file_of_another_format_into_text() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let upper = script(scripts.path(), "upper.sh", "tr a-z A-Z < \"$1\"");
    let root = collection(&rst_settings("sh", &[upper, "{input}".to_owned()]));
    fs::write(root.path().join("notes.rst"), "hello from rst\n").expect("write");
    confirm(root.path());
    let report = sync(root.path());
    assert!(
        skipped_reason(&report, "notes.rst").is_none(),
        "{:?}",
        report.skipped
    );
    assert_eq!(report.files_read, 1);
    let hits = query(root.path(), "HELLO", Mode::Words, 5, None).expect("query");
    assert_eq!(hits.len(), 1);
}

#[test]
fn a_slow_command_is_ended_at_its_time_limit() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let slow = script(scripts.path(), "slow.sh", "sleep 5");
    let settings = format!(
        "[parse]\ntimeout_seconds = 1\n[parse.commands]\nrst = [\"sh\", \"{slow}\", \"{{input}}\"]\n"
    );
    let root = collection(&settings);
    fs::write(root.path().join("a.rst"), "x").expect("write");
    confirm(root.path());
    let started = Instant::now();
    let report = sync(root.path());
    assert_eq!(skipped_reason(&report, "a.rst"), Some("timed out"));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn a_command_writing_too_much_is_ended_and_its_file_left_out() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    // 33 MiB on standard output: over the 32 MiB limit.
    let flood = script(
        scripts.path(),
        "flood.sh",
        "head -c 34603008 /dev/zero | tr '\\0' 'a'",
    );
    let root = collection(&rst_settings("sh", &[flood, "{input}".to_owned()]));
    fs::write(root.path().join("big.rst"), "x").expect("write");
    confirm(root.path());
    let report = sync(root.path());
    assert_eq!(skipped_reason(&report, "big.rst"), Some("output too large"));
}

#[test]
fn a_missing_program_and_a_failing_one_are_named_and_the_rest_goes_on() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let fail = script(scripts.path(), "fail.sh", "exit 1");
    let settings = format!(
        "[parse]\n[parse.commands]\nrst = [\"basamento-no-such-tool-xyz\", \"{{input}}\"]\nlog = [\"sh\", \"{fail}\", \"{{input}}\"]\n"
    );
    let root = collection(&settings);
    fs::write(root.path().join("a.rst"), "x").expect("write");
    fs::write(root.path().join("c.log"), "x").expect("write");
    fs::write(root.path().join("b.txt"), "plain words\n").expect("write");
    confirm(root.path());
    let report = sync(root.path());
    assert_eq!(
        skipped_reason(&report, "a.rst"),
        Some("not installed: basamento-no-such-tool-xyz")
    );
    assert_eq!(skipped_reason(&report, "c.log"), Some("failed: exit 1"));
    assert_eq!(report.files_read, 1, "the plain text file is still indexed");
}

#[test]
fn unconfirmed_commands_run_nothing_and_leave_their_files_pending() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let marker = scripts.path().join("ran.log");
    let touch = script(
        scripts.path(),
        "touch.sh",
        &format!("echo run >> '{}'; tr a-z A-Z < \"$1\"", marker.display()),
    );
    let root = collection(&rst_settings("sh", &[touch, "{input}".to_owned()]));
    fs::write(root.path().join("a.rst"), "x").expect("write");
    let report = sync(root.path());
    assert_eq!(
        skipped_reason(&report, "a.rst"),
        Some("pending: commands not confirmed")
    );
    assert!(!marker.exists(), "a pending command must not run");
}

#[test]
fn a_second_sync_runs_nothing_and_a_changed_command_runs_again() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let log = scripts.path().join("runs.log");
    let logging = script(
        scripts.path(),
        "logging.sh",
        &format!("echo run >> '{}'; cat \"$1\"", log.display()),
    );
    let root = collection(&rst_settings(
        "sh",
        &[logging.clone(), "{input}".to_owned()],
    ));
    fs::write(root.path().join("a.rst"), "words here\n").expect("write");
    confirm(root.path());
    sync(root.path());
    sync(root.path());
    let runs = |log: &Path| fs::read_to_string(log).unwrap_or_default().lines().count();
    assert_eq!(runs(&log), 1, "the second sync must not run the command");
    // A changed argument list is a new command: it waits for a new confirmation, then the
    // file is read again.
    let changed = rst_settings("sh", &[logging, "{input}".to_owned(), "--x".to_owned()]);
    fs::write(root.path().join("basamento.toml"), changed).expect("write");
    let pending = sync(root.path());
    assert_eq!(
        skipped_reason(&pending, "a.rst"),
        Some("pending: commands not confirmed")
    );
    confirm(root.path());
    sync(root.path());
    assert_eq!(runs(&log), 2, "a changed command must run again");
}

#[test]
fn a_blank_pdf_page_goes_to_ocr_with_its_page_number() {
    let scripts = TempDir::new().expect("scripts");
    let home = TempDir::new().expect("home");
    let _home = use_home(home.path());
    let ocr = script(scripts.path(), "ocr.sh", "echo \"scanned page $2\"");
    let ocr_args = format!("[\"sh\", \"{ocr}\", \"{{input}}\", \"{{page}}\"]");
    let root = collection(&format!("[parse]\nocr = {ocr_args}\n"));
    fs::write(root.path().join("scan.pdf"), pdf(&[&["Alpha words"], &[]])).expect("write");
    confirm(root.path());
    let report = sync(root.path());
    assert!(
        skipped_reason(&report, "scan.pdf").is_none(),
        "{:?}",
        report.skipped
    );
    let hits = query(root.path(), "scanned", Mode::Words, 5, None).expect("query");
    assert_eq!(hits.len(), 1, "page 2 must come from OCR");
    assert!(hits[0].entry.passage.text.contains("scanned page 2"));
}

#[test]
fn the_parse_section_refuses_unknown_keys_and_a_zero_timeout() {
    let path = Path::new("basamento.toml");
    assert!(config::read::parse(path, "[parse]\nretries = 2\n").is_err());
    assert!(config::read::parse(path, "[parse]\ntimeout_seconds = 0\n").is_err());
    let ok = config::read::parse(path, "[parse]\ntimeout_seconds = 5\n").expect("parse");
    assert_eq!(ok.base.parse.timeout_seconds, 5);
}

/// A PDF with one page per slice of lines.
#[cfg(test)]
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"
    });
    let resources = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font } });
    let mut kids = Vec::new();
    for lines in pages {
        let mut operations = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
        ];
        for (index, line) in lines.iter().enumerate() {
            operations.push(Operation::new(
                "Td",
                vec![0.into(), if index == 0 { 700.into() } else { (-14).into() }],
            ));
            operations.push(Operation::new("Tj", vec![Object::string_literal(*line)]));
        }
        operations.push(Operation::new("ET", vec![]));
        let content = Content { operations };
        let stream = doc.add_object(Stream::new(
            dictionary! {},
            content.encode().expect("content"),
        ));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => stream,
            "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        kids.push(page.into());
    }
    let count = i64::try_from(kids.len()).expect("count");
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save");
    bytes
}

#[test]
fn confirmation_is_kept_per_folder_and_asked_again_when_the_commands_change() {
    let home = TempDir::new().expect("home");
    let root = TempDir::new().expect("root");
    let _home = use_home(home.path());
    let first = config::read::parse(
        Path::new("basamento.toml"),
        "[parse.commands]\ntxt = [\"cat\", \"{input}\"]\n",
    )
    .expect("parse")
    .base
    .parse;
    assert!(!commands_consent::is_confirmed(root.path(), &first));
    commands_consent::confirm_for_sync(root.path(), &first, true, &mut |_| Answer::NoTerminal)
        .expect("--yes confirms");
    assert!(commands_consent::is_confirmed(root.path(), &first));
    let changed = config::read::parse(
        Path::new("basamento.toml"),
        "[parse.commands]\ntxt = [\"tr\", \"a\", \"b\"]\n",
    )
    .expect("parse")
    .base
    .parse;
    assert!(!commands_consent::is_confirmed(root.path(), &changed));
}

#[test]
fn every_parse_example_in_the_usage_docs_is_a_valid_config_section() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/config.md");
    let text = fs::read_to_string(docs).expect("read docs/reference/config.md");
    let blocks: Vec<&str> = text
        .split("```toml\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .filter(|block| block.contains("[parse"))
        .collect();
    assert!(
        blocks.len() >= 2,
        "expected the [parse] examples, found {}",
        blocks.len()
    );
    for block in blocks {
        if let Err(err) = config::read::parse(Path::new("basamento.toml"), block) {
            panic!("docs example does not parse: {block}\n{err}");
        }
    }
}

#[test]
fn status_warns_until_the_commands_are_confirmed() {
    let home = TempDir::new().expect("home");
    let root = collection("[parse.commands]\ntxt = [\"cat\", \"{input}\"]\n");
    let _home = use_home(home.path());
    let warned = |report: &basamento_core::status::Report| {
        report
            .problems
            .iter()
            .any(|problem| problem.message.contains("commands not confirmed"))
    };
    assert!(warned(&basamento_core::status::status_in(
        root.path(),
        None,
        home.path()
    )));
    let config = config::load(root.path()).expect("load");
    commands_consent::confirm_for_sync(root.path(), &config.parse, true, &mut |_| {
        Answer::NoTerminal
    })
    .expect("--yes confirms");
    assert!(!warned(&basamento_core::status::status_in(
        root.path(),
        None,
        home.path()
    )));
}
