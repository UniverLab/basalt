//! `parse`: the first [`Parser`]. Markdown and plain text are read as UTF-8; PDFs are read
//! page by page in a child process. A file that cannot be read gives the reason it is skipped.

use std::path::Path;

use crate::contract::{Content, Parser};
use crate::frontmatter;
use crate::pdf::child::PdfRunner;
use crate::pdf::clean::clean;
use crate::pdf::PdfText;
use crate::scan::{self, Kind};

/// Version of the Markdown and text output. Raise it whenever what [`Documents`] returns for
/// such a file changes, so the parsed text cached under the old version is not used.
pub const PARSE_VERSION_TEXT: u32 = 2;

/// Version of the PDF output; raised the same way as [`PARSE_VERSION_TEXT`].
pub const PARSE_VERSION_PDF: u32 = 1;

/// Why a PDF with no text layer is not indexed.
const SCANNED: &str = "scanned: no text layer";

/// Parses the files of a folder. A PDF is read from disk through `runner`, under `root`,
/// because the child process reads the file by its path.
#[derive(Debug, Clone, Copy)]
pub struct Documents<'a> {
    root: &'a Path,
    runner: &'a PdfRunner,
}

impl<'a> Documents<'a> {
    #[must_use]
    pub fn new(root: &'a Path, runner: &'a PdfRunner) -> Self {
        Self { root, runner }
    }
}

impl Parser for Documents<'_> {
    fn version(&self, rel: &str) -> u32 {
        match scan::kind_of(Path::new(rel)) {
            Some(Kind::Pdf) => PARSE_VERSION_PDF,
            _ => PARSE_VERSION_TEXT,
        }
    }

    fn parse(&self, rel: &str, bytes: &[u8]) -> Result<Content, String> {
        match scan::kind_of(Path::new(rel)) {
            Some(Kind::Pdf) => pdf_content(&self.root.join(rel), self.runner),
            Some(Kind::Markdown) => text_of(bytes).map(|text| markdown_content(&text)),
            _ => text_of(bytes).map(|text| Content::Text {
                markdown: false,
                text,
                fields: Vec::new(),
                fields_ok: true,
            }),
        }
    }
}

/// A Markdown file: its YAML block is read into fields and taken out of the text.
fn markdown_content(text: &str) -> Content {
    let (fields, text) = frontmatter::split(text);
    let (fields, fields_ok) = match fields {
        Ok(fields) => (fields, true),
        Err(_) => (Vec::new(), false),
    };
    Content::Text {
        markdown: true,
        text,
        fields,
        fields_ok,
    }
}

/// The paragraphs of a PDF, read in a child process; or the reason it is skipped.
fn pdf_content(path: &Path, runner: &PdfRunner) -> Result<Content, String> {
    match runner.extract(path)? {
        PdfText::Pages(pages) => {
            let paragraphs = clean(&pages);
            if paragraphs.is_empty() {
                Err(SCANNED.to_owned())
            } else {
                Ok(Content::Pages(paragraphs))
            }
        }
        PdfText::Scanned => Err(SCANNED.to_owned()),
        PdfText::Encrypted => Err("encrypted".to_owned()),
    }
}

/// The text of a file, or the reason it cannot be indexed.
fn text_of(bytes: &[u8]) -> Result<String, String> {
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| "not UTF-8".to_owned())?;
    if text.trim().is_empty() {
        return Err("empty".to_owned());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_non_utf8_files_are_skipped_with_a_reason() {
        assert_eq!(text_of(b"  \n"), Err("empty".to_owned()));
        assert_eq!(text_of(&[0xff, 0xfe]), Err("not UTF-8".to_owned()));
        assert_eq!(text_of(b"hello"), Ok("hello".to_owned()));
    }
}
