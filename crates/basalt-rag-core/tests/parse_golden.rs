//! Golden tests of the parser output. The expected text is pinned here, and so is the version
//! of each parser. A change to what a parser returns fails these tests; whoever makes the
//! change updates the golden text and raises the version in the same change, so the parsed text
//! cached under the old version is never used. Both pinned values must move together.

use std::path::Path;

use basalt_rag_core::contract::{Content, Parser};
use basalt_rag_core::parse::{Documents, PARSE_VERSION_TEXT};
use basalt_rag_core::pipeline;

/// The version the golden text below was written for.
const PINNED_TEXT_VERSION: u32 = 2;

fn documents(runner: &basalt_rag_core::pipeline::PdfRunner) -> Documents<'_> {
    Documents::new(Path::new("."), runner)
}

#[test]
fn markdown_output_is_pinned_to_its_version() {
    let runner = pipeline::pdf_runner().expect("runner");
    let parser = documents(&runner);
    let got = parser.parse("notes/a.md", b"# Alpha\n\nBody text.\n");
    assert_eq!(
        got,
        Ok(Content::Text {
            markdown: true,
            text: "# Alpha\n\nBody text.\n".to_owned(),
            fields: Vec::new(),
            fields_ok: true,
        })
    );
    assert_eq!(parser.version("notes/a.md"), PINNED_TEXT_VERSION);
    assert_eq!(PARSE_VERSION_TEXT, PINNED_TEXT_VERSION);
}

#[test]
fn plain_text_output_is_pinned_to_its_version() {
    let runner = pipeline::pdf_runner().expect("runner");
    let parser = documents(&runner);
    let got = parser.parse("notes/b.txt", b"Plain words.\n");
    assert_eq!(
        got,
        Ok(Content::Text {
            markdown: false,
            text: "Plain words.\n".to_owned(),
            fields: Vec::new(),
            fields_ok: true,
        })
    );
    assert_eq!(parser.version("notes/b.txt"), PINNED_TEXT_VERSION);
}

#[test]
fn an_empty_file_is_skipped_with_its_pinned_reason() {
    let runner = pipeline::pdf_runner().expect("runner");
    let parser = documents(&runner);
    assert_eq!(
        parser.parse("notes/empty.md", b"  \n"),
        Err("empty".to_owned())
    );
}
