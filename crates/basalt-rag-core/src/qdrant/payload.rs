//! What a point holds: the payload of each kind of point, and how a payload becomes the
//! contract's types again. Passages carry the file's fields, so a `--where` condition can be
//! checked on the passage alone.

use serde_json::{json, Value as Json};

use crate::chunk::Passage;
use crate::contract::{Entry, FileRecord, Found};
use crate::filter::Value;
use crate::frontmatter::Field;

/// Nanoseconds as a stored integer, clamped to the range of `i64`.
fn stored_ns(at: i128) -> i64 {
    i64::try_from(at.clamp(i128::from(i64::MIN), i128::from(i64::MAX))).unwrap_or(0)
}

/// One stored value of a field, flattened: kind, text and number.
fn stored_value(name: &str, list: bool, value: &Value) -> Json {
    let (kind, text, num) = match value {
        Value::Text(text) => ("text", Some(text.clone()), None),
        Value::Num(number) => ("num", None, Some(json!(number))),
        Value::Bool(flag) => ("bool", None, Some(json!(u8::from(*flag)))),
        Value::Time(at) => ("time", None, Some(json!(stored_ns(*at)))),
        Value::Day(start, _) => ("time", None, Some(json!(stored_ns(*start)))),
    };
    json!({"name": name, "kind": kind, "list": list, "text": text, "num": num})
}

/// The fields of a file, one entry per stored value.
#[must_use]
pub fn fields_json(fields: &[Field]) -> Json {
    let values: Vec<Json> = fields
        .iter()
        .flat_map(|field| {
            field
                .values
                .iter()
                .map(|value| stored_value(&field.name, field.list, value))
        })
        .collect();
    Json::Array(values)
}

/// The extension of a path, without the dot; empty when it has none.
#[must_use]
pub fn ext_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_owned()
}

/// Where a passage or parent sits: the lines or pages of its payload.
fn place_json(passage: &Passage) -> Json {
    json!({
        "heading_path": passage.heading_path,
        "start_line": passage.start_line,
        "end_line": passage.end_line,
        "page_start": passage.page_start,
        "page_end": passage.page_end,
        "text": passage.text,
    })
}

/// The payload of a passage point.
#[must_use]
pub fn passage_json(
    scope: &str,
    generation: &str,
    entry: &Entry,
    hash: &str,
    record: Option<&FileRecord>,
    fields: &[Field],
    parent: Option<i64>,
) -> Json {
    let mut payload = place_json(&entry.passage);
    let extra = json!({
        "kind": "passage",
        "collection": scope,
        "path": entry.file,
        "generation": generation,
        "context": entry.context,
        "hash": hash,
        "ext": ext_of(&entry.file),
        "modified_ns": record.map_or(0, |r| r.mtime_ns),
        "fields": fields_json(fields),
        "parent": parent,
    });
    merge(&mut payload, extra);
    payload
}

/// The payload of a parent point: the whole section it stands for.
#[must_use]
pub fn parent_json(scope: &str, generation: &str, entry: &Entry) -> Json {
    let mut payload = place_json(&entry.passage);
    merge(
        &mut payload,
        json!({"kind": "parent", "collection": scope, "path": entry.file, "generation": generation}),
    );
    payload
}

/// The payload of a file marker: the generation that is current for the path, and the record.
#[must_use]
pub fn marker_json(scope: &str, generation: &str, record: &FileRecord, fields: &[Field]) -> Json {
    json!({
        "kind": "file",
        "collection": scope,
        "path": record.path,
        "generation": generation,
        "size": record.size,
        "mtime_ns": record.mtime_ns,
        "sha256": record.sha256,
        "skipped": record.skipped,
        "fields_ok": record.fields_ok,
        "fields": fields_json(fields),
    })
}

/// Adds the keys of `extra` to the object `base`.
fn merge(base: &mut Json, extra: Json) {
    if let (Some(base), Json::Object(extra)) = (base.as_object_mut(), extra) {
        base.extend(extra);
    }
}

/// A passage or parent found by its point id.
#[must_use]
pub fn found_of(id: i64, payload: &Json) -> Found {
    let text = |key: &str| payload.get(key).and_then(Json::as_str).unwrap_or_default();
    let number = |key: &str| {
        payload
            .get(key)
            .and_then(Json::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    let optional = |key: &str| {
        payload
            .get(key)
            .and_then(Json::as_u64)
            .and_then(|n| usize::try_from(n).ok())
    };
    Found {
        id,
        entry: Entry {
            file: text("path").to_owned(),
            passage: Passage {
                heading_path: text("heading_path").to_owned(),
                start_line: number("start_line"),
                end_line: number("end_line"),
                page_start: optional("page_start"),
                page_end: optional("page_end"),
                text: text("text").to_owned(),
            },
            context: text("context").to_owned(),
        },
    }
}

/// The file record a marker holds.
#[must_use]
pub fn record_of(payload: &Json) -> FileRecord {
    FileRecord {
        path: payload
            .get("path")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        size: payload.get("size").and_then(Json::as_i64).unwrap_or(0),
        mtime_ns: payload.get("mtime_ns").and_then(Json::as_i64).unwrap_or(0),
        sha256: payload
            .get("sha256")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        skipped: payload
            .get("skipped")
            .and_then(Json::as_str)
            .map(str::to_owned),
        fields_ok: payload
            .get("fields_ok")
            .and_then(Json::as_bool)
            .unwrap_or(false),
    }
}
