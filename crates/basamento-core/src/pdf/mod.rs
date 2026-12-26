//! `pdf`: the text of PDF files, page by page. Parsing runs in a child process (see
//! [`child`]) so that a file which crashes or hangs the parser cannot stop a sync.
//! Text that is not in a text layer is not read: a scanned PDF needs OCR, which Basamento
//! does not do. The text of each page is read with `pdf-extract`, which places spaces from
//! glyph positions; `lopdf` loads the file and is the fallback (see [`extract`]).

pub mod child;
pub mod clean;
mod content_filter;
pub mod extract;
mod strip;
#[cfg(test)]
mod strip_tests;
mod tokens;

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

/// What a PDF gives when it is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PdfText {
    /// The text of every page, in order; the first item is page 1.
    Pages(Vec<String>),
    /// No page has a text layer.
    Scanned,
    /// Protected by a password, which Basamento does not have.
    Encrypted,
}

/// Which readers give the text of a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// `pdf-extract`, with the `lopdf` text as the fallback.
    Both,
    /// `lopdf` alone: the `pdf-extract` reader is not run.
    LopdfOnly,
}

/// Reads the text of every page of a PDF held in memory. The error is the reason the file
/// cannot be read. The drawing instructions are dropped before either reader runs.
pub fn pages_of(bytes: &[u8]) -> Result<PdfText, String> {
    pages_with(bytes, true)
}

/// [`pages_of`] with `lopdf` alone, as the `lopdf` reader setting asks for.
pub fn pages_of_lopdf(bytes: &[u8]) -> Result<PdfText, String> {
    read_pages(bytes, true, Reader::LopdfOnly)
}

/// [`pages_of`], with the content filter on or off. Off is the reference the tests compare to.
fn pages_with(bytes: &[u8], filter: bool) -> Result<PdfText, String> {
    read_pages(bytes, filter, Reader::Both)
}

fn read_pages(bytes: &[u8], filter: bool, reader: Reader) -> Result<PdfText, String> {
    let doc = match lopdf::Document::load_mem(bytes) {
        Ok(doc) => doc,
        Err(lopdf::Error::Decryption(_) | lopdf::Error::Unimplemented(_)) => {
            return Ok(PdfText::Encrypted)
        }
        Err(err) => return Err(format!("unreadable: {err}")),
    };
    if doc.is_encrypted() {
        return Ok(PdfText::Encrypted);
    }
    let (read_bytes, doc) = if filter {
        strip::filtered_document(bytes, doc).map_err(|err| format!("unreadable: {err}"))?
    } else {
        (Cow::Borrowed(bytes), doc)
    };
    // A page whose text cannot be decoded counts as blank; the other pages still index.
    let lopdf_pages: Vec<String> = doc
        .get_pages()
        .keys()
        .map(|number| doc.extract_text(&[*number]).unwrap_or_default())
        .collect();
    // Every page is given, blank ones too: OCR needs to know which pages to read.
    let expected = lopdf_pages.len();
    let pages = match reader {
        Reader::Both => extract::choose_pages(
            &read_bytes,
            expected,
            extract::positioned_pages,
            lopdf_pages,
        ),
        Reader::LopdfOnly => lopdf_pages,
    };
    Ok(PdfText::Pages(pages))
}
