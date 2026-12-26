//! The `Parser` contract suite.

use basalt_rag_core::contract::{Content, Parser};
use basalt_rag_core::parse::Documents;
use basalt_rag_core::pipeline;
use tempfile::TempDir;

/// Runs the `Parser` contract against `parser`: text and Markdown come back as text, and an
/// empty or non-UTF-8 item gives its skip reason.
pub fn check_parser(parser: &dyn Parser) {
    assert_eq!(
        parser.parse("a.md", b"# A\n\nalpha\n"),
        Ok(Content::Text {
            markdown: true,
            text: "# A\n\nalpha\n".to_owned(),
            fields: Vec::new(),
            fields_ok: true,
        })
    );
    assert_eq!(
        parser.parse("sub/b.txt", b"beta\n"),
        Ok(Content::Text {
            markdown: false,
            text: "beta\n".to_owned(),
            fields: Vec::new(),
            fields_ok: true,
        })
    );
    assert_eq!(parser.parse("c.md", b"  \n"), Err("empty".to_owned()));
    assert_eq!(
        parser.parse("d.txt", &[0xff, 0xfe]),
        Err("not UTF-8".to_owned())
    );
}

#[test]
fn the_documents_parser_meets_the_parser_contract() {
    let dir = TempDir::new().unwrap();
    // Text items never start the child process, so this binary stands in for the runner.
    let runner = pipeline::pdf_runner().unwrap();
    check_parser(&Documents::new(dir.path(), &runner));
}
