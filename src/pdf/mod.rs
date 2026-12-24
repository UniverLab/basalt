//! `pdf`: the text of PDF files, page by page. Parsing runs in a child process (see
//! [`child`]) so that a file which crashes or hangs the parser cannot stop a sync.
//! Text that is not in a text layer is not read: a scanned PDF needs OCR, which Basalt
//! does not do.

pub mod child;
pub mod clean;

use serde::{Deserialize, Serialize};

/// What a PDF gives when it is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PdfText {
    /// The text of every page, in order; the first item is page 1.
    Pages(Vec<String>),
    /// No page has a text layer.
    Scanned,
    /// Protected by a password, which Basalt does not have.
    Encrypted,
}

/// Reads the text of every page of a PDF held in memory. The error is the reason the file
/// cannot be read.
pub fn pages_of(bytes: &[u8]) -> Result<PdfText, String> {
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
    // A page whose text cannot be decoded counts as blank; the other pages still index.
    let pages: Vec<String> = doc
        .get_pages()
        .keys()
        .map(|number| doc.extract_text(&[*number]).unwrap_or_default())
        .collect();
    if pages.iter().all(|text| text.trim().is_empty()) {
        Ok(PdfText::Scanned)
    } else {
        Ok(PdfText::Pages(pages))
    }
}
