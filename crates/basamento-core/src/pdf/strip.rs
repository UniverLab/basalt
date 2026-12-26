//! The filter applied to a loaded PDF before either reader reads it: the page contents and the
//! form XObjects are filtered in place. When something changed, the document is serialised
//! and both readers get those bytes, so the filtered streams are what they see.

use std::borrow::Cow;
use std::collections::BTreeSet;

use lopdf::{Document, Object, ObjectId};

use super::content_filter::filter_content;

/// Filters every page content stream and form XObject that the filter makes shorter. Returns
/// how many streams were replaced. A stream that cannot be decoded or followed is left as it is.
pub fn strip_document(doc: &mut Document) -> usize {
    let mut changed = 0;
    for id in content_ids(doc) {
        let Some(filtered) = filtered_copy(doc, id) else {
            continue;
        };
        if let Ok(Object::Stream(stream)) = doc.get_object_mut(id) {
            stream.set_plain_content(filtered);
            changed += 1;
        }
    }
    changed
}

/// The page content streams and the form XObjects of the document, each once.
fn content_ids(doc: &Document) -> BTreeSet<ObjectId> {
    let mut ids: BTreeSet<ObjectId> = doc
        .page_iter()
        .flat_map(|page| doc.get_page_contents(page))
        .collect();
    ids.extend(
        doc.objects
            .iter()
            .filter(|(_, object)| is_form(object))
            .map(|(id, _)| *id),
    );
    ids
}

fn is_form(object: &Object) -> bool {
    let Object::Stream(stream) = object else {
        return false;
    };
    stream
        .dict
        .get(b"Subtype")
        .and_then(Object::as_name)
        .is_ok_and(|name| name == b"Form")
}

/// The filtered content of the stream `id`, when it decodes, can be followed and got shorter.
fn filtered_copy(doc: &Document, id: ObjectId) -> Option<Vec<u8>> {
    let Ok(Object::Stream(stream)) = doc.get_object(id) else {
        return None;
    };
    let raw = stream.decompressed_content().ok()?;
    let filtered = filter_content(&raw)?;
    (filtered.len() < raw.len()).then_some(filtered)
}

/// The bytes and the loaded document both readers use. A document with nothing filtered keeps
/// its original bytes. If the filtered document cannot be saved or read back, the original
/// bytes are used: the filter never fails a file.
pub fn filtered_document(
    bytes: &[u8],
    mut doc: Document,
) -> Result<(Cow<'_, [u8]>, Document), lopdf::Error> {
    if strip_document(&mut doc) == 0 {
        return Ok((Cow::Borrowed(bytes), doc));
    }
    let mut out = Vec::with_capacity(bytes.len());
    if doc.save_to(&mut out).is_ok() {
        if let Ok(read) = Document::load_mem(&out) {
            return Ok((Cow::Owned(out), read));
        }
    }
    Ok((Cow::Borrowed(bytes), Document::load_mem(bytes)?))
}
