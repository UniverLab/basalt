//! The filter on whole PDFs, built in code: a page with thousands of path operators around
//! text, a form XObject, and a broken stream. The text read with the filter must equal the
//! text read without it.

use std::borrow::Cow;

use lopdf::{dictionary, Document, Object, Stream};

use super::strip::{filtered_document, strip_document};
use super::{pages_with, PdfText};

fn media_box() -> Object {
    Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()])
}

/// A one-page PDF whose page content is `page` and whose form XObject `X1` is `form`.
fn pdf_with(page: &[u8], form: &[u8]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let form_id = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => media_box() },
        form.to_vec(),
    ));
    let content_id = doc.add_object(Stream::new(dictionary! {}, page.to_vec()));
    let resources = dictionary! {
        "Font" => dictionary! { "F1" => font_id },
        "XObject" => dictionary! { "X1" => form_id },
    };
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        "Resources" => resources, "MediaBox" => media_box(),
    });
    let pages = dictionary! { "Type" => "Pages", "Kids" => Object::Array(vec![Object::Reference(page_id)]), "Count" => 1 };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).expect("the test PDF is saved");
    out
}

/// A page with `paths` path operators before and after three text objects, and the form drawn.
fn heavy_page() -> Vec<u8> {
    let paths = "10 10 m 20 20 l S\n".repeat(100_000);
    format!(
        "{paths}q 1 0 0 1 0 0 cm /X1 Do Q\n\
         BT /F1 12 Tf 10 700 Td (Hello) Tj ET\n\
         {paths}BT /F1 12 Tf 10 680 Td (World) Tj ET\n\
         {paths}BT /F1 12 Tf 10 660 Td (Third) Tj ET\n{paths}"
    )
    .into_bytes()
}

/// A page whose text holds `ET` in a string and whose inline image data holds `BT`.
fn tricky_page() -> Vec<u8> {
    b"BT /F1 12 Tf 10 700 Td (Stop ET Start) Tj ET\n\
      q BI /W 1 /H 1 /BPC 8 /CS /G ID BT EI Q\n\
      BT /F1 12 Tf 10 680 Td (Last) Tj ET\n"
        .to_vec()
}

fn first_page_content_len(doc: &Document) -> usize {
    let page = doc.page_iter().next().expect("the test PDF has a page");
    let id = *doc
        .get_page_contents(page)
        .first()
        .expect("the page has a content stream");
    match doc.get_object(id) {
        Ok(Object::Stream(stream)) => stream.content.len(),
        _ => panic!("the page content is a stream"),
    }
}

/// The content of the form XObject in the document, found by its `/Subtype /Form`.
fn form_content(doc: &Document) -> Option<Vec<u8>> {
    doc.objects.values().find_map(|object| match object {
        Object::Stream(stream)
            if stream
                .dict
                .get(b"Subtype")
                .and_then(Object::as_name)
                .is_ok_and(|name| name == b"Form") =>
        {
            Some(stream.content.clone())
        }
        _ => None,
    })
}

#[test]
fn a_form_xobject_with_drawing_is_filtered_and_keeps_its_text() {
    let form = format!(
        "{}BT /F1 12 Tf (Form) Tj ET",
        "10 10 m 20 20 l S\n".repeat(100_000)
    );
    let bytes = pdf_with(b"q /X1 Do Q", form.as_bytes());
    let mut doc = Document::load_mem(&bytes).expect("the test PDF loads");
    assert_eq!(strip_document(&mut doc), 1, "only the form is filtered");
    let content = form_content(&doc).expect("the form is in the document");
    assert!(
        content.len() < 10_000,
        "the filtered form is {} bytes",
        content.len()
    );
    assert!(String::from_utf8_lossy(&content).contains("(Form) Tj"));
}

#[test]
fn the_filtered_page_content_is_small() {
    let bytes = pdf_with(&heavy_page(), b"BT /F1 12 Tf (Form) Tj ET");
    let mut doc = Document::load_mem(&bytes).expect("the test PDF loads");
    let changed = strip_document(&mut doc);
    assert!(changed >= 1, "the page content was filtered");
    let len = first_page_content_len(&doc);
    assert!(len < 10_000, "the filtered page content is {len} bytes");
}

#[test]
fn the_text_is_the_same_with_and_without_the_filter() {
    let bytes = pdf_with(&heavy_page(), b"BT /F1 12 Tf (Form) Tj ET");
    let filtered = pages_with(&bytes, true);
    assert_eq!(filtered, pages_with(&bytes, false));
    match filtered {
        Ok(PdfText::Pages(texts)) => {
            assert!(texts[0].contains("Hello"), "page text: {:?}", texts[0]);
            assert!(texts[0].contains("World"), "page text: {:?}", texts[0]);
            assert!(texts[0].contains("Third"), "page text: {:?}", texts[0]);
        }
        other => panic!("expected the pages, got {other:?}"),
    }
}

#[test]
fn a_string_holding_et_and_an_inline_image_holding_bt_keep_the_text() {
    let bytes = pdf_with(&tricky_page(), b"BT /F1 12 Tf (Form) Tj ET");
    let filtered = pages_with(&bytes, true);
    assert_eq!(filtered, pages_with(&bytes, false));
    match filtered {
        Ok(PdfText::Pages(texts)) => {
            assert!(texts[0].contains("Stop"), "page text: {:?}", texts[0]);
            assert!(texts[0].contains("Last"), "page text: {:?}", texts[0]);
        }
        other => panic!("expected the pages, got {other:?}"),
    }
}

#[test]
fn a_broken_stream_is_used_unfiltered_and_the_text_is_the_same() {
    let broken = b"BT /F1 12 Tf 10 10 Td (Hello) Tj ET\nBT (x";
    let bytes = pdf_with(broken, b"0 0 m BT /F1 12 Tf (Form) Tj ET");
    let filtered = pages_with(&bytes, true);
    assert!(filtered.is_ok(), "the broken stream does not fail the file");
    assert_eq!(filtered, pages_with(&bytes, false));
}

#[test]
fn a_document_with_nothing_to_filter_keeps_its_bytes() {
    let bytes = pdf_with(
        b"BT /F1 12 Tf 10 10 Td (Hello) Tj ET",
        b"BT /F1 12 Tf (Form) Tj ET",
    );
    let doc = Document::load_mem(&bytes).expect("the test PDF loads");
    let (read, _) = filtered_document(&bytes, doc).expect("the document is read");
    assert!(
        matches!(read, Cow::Borrowed(_)),
        "the original bytes are kept"
    );
}
