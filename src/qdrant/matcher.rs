//! The conditions of `query --where`, checked on a point's payload. The same conditions the SQL
//! of the other stores states: a document field holds when one of its stored values does.

use std::path::Path;

use serde_json::Value as Json;

use crate::filter::{glob_match, Cond, Field, Filter, Op, Value};

/// Whether a passage's payload meets every condition of the filter.
#[must_use]
pub fn passes(payload: &Json, filter: &Filter) -> bool {
    filter.conds.iter().all(|cond| cond_holds(payload, cond))
}

fn cond_holds(payload: &Json, cond: &Cond) -> bool {
    match &cond.field {
        Field::Doc(name) => doc_holds(payload, name, cond),
        builtin => builtin_holds(payload, builtin, cond),
    }
}

/// A condition on the file: its path, extension or modification time.
fn builtin_holds(payload: &Json, field: &Field, cond: &Cond) -> bool {
    let path = payload
        .get("path")
        .and_then(Json::as_str)
        .unwrap_or_default();
    let mtime = payload
        .get("modified_ns")
        .and_then(Json::as_i64)
        .map_or(0, i128::from);
    match (field, &cond.value, cond.op) {
        (Field::Path, Value::Text(text), Op::Eq) => path == text.as_str(),
        (Field::Path, Value::Text(pattern), Op::Glob) => glob_match(pattern, path),
        (Field::Ext, Value::Text(ext), _) => {
            Path::new(path).extension().and_then(|e| e.to_str()) == Some(ext.as_str())
        }
        (Field::Modified, value, Op::Ge) => value.bounds().is_some_and(|(lo, _)| mtime >= lo),
        (Field::Modified, value, Op::Le) => value.bounds().is_some_and(|(_, hi)| mtime <= hi),
        _ => false,
    }
}

/// The stored kind of a value, as the payload names it.
fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Text(_) => "text",
        Value::Num(_) => "num",
        Value::Bool(_) => "bool",
        Value::Time(_) | Value::Day(..) => "time",
    }
}

/// A condition on a field of the document: one stored value of that name and kind must pass.
fn doc_holds(payload: &Json, name: &str, cond: &Cond) -> bool {
    let kind = kind_of(&cond.value);
    payload
        .get("fields")
        .and_then(Json::as_array)
        .is_some_and(|fields| {
            fields
                .iter()
                .any(|stored| stored_matches(stored, name, kind, cond))
        })
}

fn stored_matches(stored: &Json, name: &str, kind: &str, cond: &Cond) -> bool {
    if stored.get("name").and_then(Json::as_str) != Some(name)
        || stored.get("kind").and_then(Json::as_str) != Some(kind)
    {
        return false;
    }
    // A list field matches on any element for `has`; the other operators need a single value.
    let scalar = cond.op == Op::Has || !stored.get("list").and_then(Json::as_bool).unwrap_or(false);
    scalar
        && match kind {
            "time" => time_test(stored, cond),
            "text" => text_test(stored, cond),
            _ => number_test(stored, cond),
        }
}

/// A stored instant (nanoseconds, whole) against the bounds of the value.
fn time_test(stored: &Json, cond: &Cond) -> bool {
    let Some(at) = stored.get("num").and_then(Json::as_i64).map(i128::from) else {
        return false;
    };
    let Some((lo, hi)) = cond.value.bounds() else {
        return false;
    };
    let inside = lo <= at && at <= hi;
    match cond.op {
        Op::Eq | Op::Has => inside,
        Op::Ne => !inside,
        Op::Ge => at >= lo,
        Op::Le => at <= hi,
        Op::Glob => false,
    }
}

/// A stored text against a text value; the operators that order it never match.
fn text_test(stored: &Json, cond: &Cond) -> bool {
    let (Some(text), Value::Text(wanted)) =
        (stored.get("text").and_then(Json::as_str), &cond.value)
    else {
        return false;
    };
    match cond.op {
        Op::Eq | Op::Has => text == wanted,
        Op::Ne => text != wanted,
        Op::Ge | Op::Le | Op::Glob => false,
    }
}

/// A stored number or bool against a number or bool value.
fn number_test(stored: &Json, cond: &Cond) -> bool {
    let Some(num) = stored.get("num").and_then(Json::as_f64) else {
        return false;
    };
    let wanted = match cond.value {
        Value::Num(n) => n,
        Value::Bool(flag) => f64::from(u8::from(flag)),
        _ => return false,
    };
    match cond.op {
        Op::Eq | Op::Has => num == wanted,
        Op::Ne => num != wanted,
        Op::Ge => num >= wanted,
        Op::Le => num <= wanted,
        Op::Glob => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::parse;
    use serde_json::json;

    fn payload() -> Json {
        json!({
            "path": "notes/a.md",
            "modified_ns": 1_000_i64,
            "fields": [
                {"name": "status", "kind": "text", "list": false, "text": "open"},
                {"name": "tags", "kind": "text", "list": true, "text": "rust"},
                {"name": "pages", "kind": "num", "list": false, "num": 3.0}
            ]
        })
    }

    fn holds(query: &str) -> bool {
        passes(&payload(), &parse(query).expect("parses"))
    }

    #[test]
    fn builtins_and_document_fields_are_checked_on_the_payload() {
        assert!(holds("path ~ \"notes/**\""));
        assert!(holds("path = \"notes/a.md\""));
        assert!(!holds("path = \"other.md\""));
        assert!(holds("status = \"open\""));
        assert!(!holds("status = \"closed\""));
        assert!(holds("tags has \"rust\""));
        assert!(holds("pages >= 2"));
        assert!(!holds("missing = \"x\""));
    }
}
