//! PDF files in `sync`: page citations, cleaned text, and the failures that must not stop
//! a run. The PDFs are built here with lopdf, so no test needs a file from outside.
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
use std::path::{Path, PathBuf};
use std::time::Duration;

use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::pdf::child::PdfRunner;
use basamento_core::{
    init, query, sync_with_runner, to_json, Answer, CollectionHit, Hit, Mode, SyncReport,
};
use lopdf::content::{Content, Operation};
use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};
use lopdf::{dictionary, Document, Object, Stream};
use tempfile::TempDir;

/// The `basamento` binary, which reads PDFs as a child process.
const BIN: &str = env!("CARGO_BIN_EXE_basamento");

#[cfg(test)]
fn runner() -> PdfRunner {
    PdfRunner {
        program: PathBuf::from(BIN),
        args: vec!["internal-pdf-extract".to_owned()],
        timeout: Duration::from_secs(30),
    }
}

#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    dir
}

/// A PDF with one page per slice of lines, each line set in Helvetica 12 point.
#[cfg(test)]
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    pdf_of_operations(pages.iter().map(|lines| page_operations(lines)).collect())
}

/// A PDF with one page per list of content-stream operations.
#[cfg(test)]
fn pdf_of_operations(pages: Vec<Vec<Operation>>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"
    });
    let resources = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font } });
    let mut kids = Vec::new();
    let count = pages.len() as i64;
    for operations in pages {
        let content = Content { operations };
        let bytes = content.encode().expect("content stream");
        // Compressed like real files, so the reader's Flate decoding is exercised too.
        let mut stream = Stream::new(dictionary! {}, bytes);
        stream.compress().expect("compress content");
        let contents = doc.add_object(stream);
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => contents,
            "Resources" => resources,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        kids.push(Object::Reference(page));
    }
    doc.set_object(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count },
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    save(&mut doc)
}

#[cfg(test)]
fn page_operations(lines: &[&str]) -> Vec<Operation> {
    let mut operations = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let y = 740 - 20 * index as i64;
        operations.extend([
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
            Operation::new("Td", vec![72.into(), y.into()]),
            Operation::new("Tj", vec![Object::string_literal(*line)]),
            Operation::new("ET", vec![]),
        ]);
    }
    operations
}

/// The same one-page PDF, protected with a user password.
#[cfg(test)]
fn encrypted_pdf() -> Vec<u8> {
    let mut doc = Document::load_mem(&pdf(&[&["Secret words"]])).expect("load");
    // Encryption needs the file identifier that every PDF trailer carries.
    let id = Object::string_literal(b"basamento-test-id".to_vec());
    doc.trailer.set("ID", vec![id.clone(), id]);
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "secret",
        key_length: 128,
        permissions: Permissions::all(),
    })
    .expect("encryption state");
    doc.encrypt(&state).expect("encrypt");
    save(&mut doc)
}

#[cfg(test)]
fn save(doc: &mut Document) -> Vec<u8> {
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save");
    bytes
}

#[cfg(test)]
fn write(root: &Path, name: &str, bytes: &[u8]) {
    fs::write(root.join(name), bytes).expect("write pdf");
}

#[cfg(test)]
fn sync(root: &Path, runner: &PdfRunner) -> SyncReport {
    sync_with_runner(root, &mut FakeEmbedder::new(), &mut |_| {}, runner).expect("sync")
}

#[cfg(test)]
fn words(root: &Path, text: &str) -> Vec<Hit> {
    query(root, text, Mode::Words, 10, None).expect("query")
}

#[cfg(test)]
fn skipped_reason<'a>(report: &'a SyncReport, file: &str) -> Option<&'a str> {
    report
        .skipped
        .iter()
        .find(|(name, _)| name == file)
        .map(|(_, reason)| reason.as_str())
}

#[test]
fn a_pdf_hit_cites_its_page_and_has_no_lines_in_json() {
    let dir = collection();
    write(
        dir.path(),
        "paper.pdf",
        &pdf(&[&["Alpha introduction"], &["Beta findings are here"]]),
    );
    sync(dir.path(), &runner());
    let hits = words(dir.path(), "findings");
    assert_eq!(hits.len(), 1);
    let passage = &hits[0].entry.passage;
    // Both short paragraphs fit one passage, so it cites the range that contains the hit.
    assert_eq!((passage.page_start, passage.page_end), (Some(1), Some(2)));
    let answer = Answer {
        hits: hits
            .into_iter()
            .map(|hit| CollectionHit {
                collection: "papers".to_owned(),
                uri: None,
                hit,
            })
            .collect(),
        ..Answer::default()
    };
    let json = to_json("findings", Mode::Words, &answer);
    let result = &json["results"][0];
    assert_eq!(result["page_start"], 1);
    assert_eq!(result["page_end"], 2);
    assert!(result["start_line"].is_null(), "{result}");
    assert!(result["end_line"].is_null(), "{result}");
}

#[test]
fn words_split_only_by_position_are_separate() {
    // Two words on one line, at different x positions, with no space character between them.
    let line = |x: i64, word: &str| {
        vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
            Operation::new("Td", vec![x.into(), 700.into()]),
            Operation::new("Tj", vec![Object::string_literal(word)]),
            Operation::new("ET", vec![]),
        ]
    };
    let mut operations = line(72, "Alpha");
    operations.extend(line(150, "Beta"));
    let dir = collection();
    write(dir.path(), "gap.pdf", &pdf_of_operations(vec![operations]));
    sync(dir.path(), &runner());
    let alpha = words(dir.path(), "Alpha");
    let beta = words(dir.path(), "Beta");
    assert_eq!(alpha.len(), 1);
    assert_eq!(beta.len(), 1);
    assert!(
        alpha[0].entry.passage.text.contains("Alpha Beta"),
        "{}",
        alpha[0].entry.passage.text
    );
}

#[test]
fn a_word_split_by_a_hyphen_at_a_line_end_is_joined() {
    let dir = collection();
    write(
        dir.path(),
        "split.pdf",
        &pdf(&[&["The impor-", "tant part"]]),
    );
    sync(dir.path(), &runner());
    let hits = words(dir.path(), "important");
    assert_eq!(hits.len(), 1);
    assert!(hits[0].entry.passage.text.contains("important part"));
}

#[test]
fn a_header_that_repeats_on_every_page_is_left_out() {
    let dir = collection();
    write(
        dir.path(),
        "digest.pdf",
        &pdf(&[
            &["Quarterly Digest", "alpha body"],
            &["Quarterly Digest", "bravo body"],
            &["Quarterly Digest", "charlie body"],
            &["Quarterly Digest", "delta body"],
        ]),
    );
    sync(dir.path(), &runner());
    assert!(words(dir.path(), "Quarterly").is_empty());
    let hits = words(dir.path(), "charlie");
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].entry.passage.text.contains("Quarterly"));
    // The four short bodies share one passage, which cites pages 1 to 4.
    assert_eq!(
        (
            hits[0].entry.passage.page_start,
            hits[0].entry.passage.page_end
        ),
        (Some(1), Some(4))
    );
}

#[test]
fn a_pdf_without_text_is_reported_as_scanned_and_not_indexed() {
    let dir = collection();
    write(dir.path(), "blank.pdf", &pdf(&[&[]]));
    let report = sync(dir.path(), &runner());
    assert_eq!(
        skipped_reason(&report, "blank.pdf"),
        Some("scanned: no text layer")
    );
    assert_eq!(report.passages, 0);
}

#[test]
fn an_encrypted_pdf_is_reported_as_encrypted() {
    let dir = collection();
    write(dir.path(), "locked.pdf", &encrypted_pdf());
    let report = sync(dir.path(), &runner());
    assert_eq!(skipped_reason(&report, "locked.pdf"), Some("encrypted"));
    assert_eq!(report.passages, 0);
}

#[test]
fn a_pdf_that_hangs_or_crashes_is_reported_and_the_rest_is_indexed() {
    let dir = collection();
    write(dir.path(), "good.pdf", &pdf(&[&["Gamma survives"]]));
    write(dir.path(), "hang.pdf", &pdf(&[&["never read"]]));
    write(dir.path(), "crash.pdf", &pdf(&[&["never read"]]));
    // Stands in for the reader: the file name decides whether it hangs, crashes or reads.
    let script = r#"case "${2##*/}" in hang*) sleep 30 ;; crash*) echo boom >&2; exit 3 ;; *) exec "$1" internal-pdf-extract "$2" ;; esac"#;
    let guarded = PdfRunner {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
            BIN.to_owned(),
        ],
        timeout: Duration::from_secs(1),
    };
    let report = sync(dir.path(), &guarded);
    assert_eq!(skipped_reason(&report, "hang.pdf"), Some("timed out"));
    assert_eq!(skipped_reason(&report, "crash.pdf"), Some("crashed: boom"));
    assert_eq!(words(dir.path(), "Gamma").len(), 1);
}

#[test]
fn a_failed_pdf_keeps_its_reason_without_being_read_again() {
    let dir = collection();
    write(dir.path(), "blank.pdf", &pdf(&[&[]]));
    let first = sync(dir.path(), &runner());
    assert_eq!(
        skipped_reason(&first, "blank.pdf"),
        Some("scanned: no text layer")
    );
    // A reader that cannot start would give another reason if the file were read again.
    let missing = PdfRunner {
        program: PathBuf::from("/nonexistent/pdf-reader"),
        args: Vec::new(),
        timeout: Duration::from_secs(5),
    };
    let second = sync(dir.path(), &missing);
    assert_eq!(
        skipped_reason(&second, "blank.pdf"),
        Some("scanned: no text layer")
    );
}
