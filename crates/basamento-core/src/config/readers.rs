//! `[parse] pdf` and `[parse.readers]`: the reader of PDF files and the custom readers it may
//! name. `pdf-extract` and `lopdf` are built in; a custom reader is a command in the form of
//! `[parse.commands]`, and the settings check refuses a name that is not one of these.

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Table, Value};

use super::read::{argv, fail, wrong};
use super::Parse;
use crate::error::Result;

/// The reader used when `pdf` is not set: `pdf-extract`, with `lopdf` as its fallback.
pub const DEFAULT: &str = "pdf-extract";
/// The reader that reads PDF files with `lopdf` only.
pub const LOPDF: &str = "lopdf";

/// Names a custom reader may not take: the built-in readers.
const RESERVED: &[&str] = &[DEFAULT, LOPDF];

/// Reads `[parse.readers]`: each name to its command. A reserved name is refused.
pub fn parse_readers(path: &Path, table: &Table) -> Result<BTreeMap<String, Vec<String>>> {
    let mut readers = BTreeMap::new();
    match table.get("readers") {
        None => {}
        Some(Value::Table(map)) => {
            for (name, value) in map {
                if RESERVED.contains(&name.as_str()) {
                    return Err(fail(
                        path,
                        format!("[parse.readers] {name} is a built-in reader; choose another name"),
                    ));
                }
                if name.is_empty() || name.trim() != name {
                    return Err(fail(
                        path,
                        format!("[parse.readers] {name:?} is not a reader name"),
                    ));
                }
                let what = format!("[parse.readers] {name}");
                readers.insert(name.clone(), argv(path, &what, value)?);
            }
        }
        Some(_) => {
            return Err(wrong(
                path,
                "parse",
                "readers",
                "a table of name = [command, arguments...]",
            ))
        }
    }
    Ok(readers)
}

/// The name of the reader `parse` resolves to: `pdf` when it is set, `pdf-extract` otherwise.
#[must_use]
pub fn resolved_name(parse: &Parse) -> &str {
    parse.pdf.as_deref().unwrap_or(DEFAULT)
}

/// Refuses a `pdf` that is neither a built-in reader nor a name in `readers`, and lists the
/// names that are valid.
pub fn check_pdf(
    path: &Path,
    pdf: Option<&str>,
    readers: &BTreeMap<String, Vec<String>>,
) -> Result<()> {
    let Some(name) = pdf else {
        return Ok(());
    };
    if RESERVED.contains(&name) || readers.contains_key(name) {
        return Ok(());
    }
    let mut valid: Vec<&str> = RESERVED.to_vec();
    valid.extend(readers.keys().map(String::as_str));
    Err(fail(
        path,
        format!(
            "[parse] pdf = \"{name}\" is not a reader; valid names: {}",
            valid.join(", ")
        ),
    ))
}
