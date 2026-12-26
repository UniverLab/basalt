//! `eval --matrix --write`: saves the winner's settings into `basamento.toml`, keeping the
//! comments and every other setting as they are.

use std::path::Path;
use std::str::FromStr;

use toml_edit::{DocumentMut, Item, Table};

use super::grid::Setting;
use crate::error::{Error, Result};

/// Writes each setting of `winner` into its section of the file at `path`.
pub fn write_winner(path: &Path, winner: &[Setting]) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut document = DocumentMut::from_str(&text).map_err(|err| Error::Config {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    for (key, value) in winner {
        let Some((section, name)) = key.split_once('.') else {
            continue;
        };
        let literal = DocumentMut::from_str(&format!("value = {value}"))
            .map_err(|err| Error::Eval(format!("{key}: {err}")))?;
        let Some(item) = literal.get("value") else {
            continue;
        };
        let table = document
            .entry(section)
            .or_insert(Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| {
                Error::Eval(format!(
                    "[{section}] is not a table, so {key} cannot be saved"
                ))
            })?;
        set_keeping_comment(table, name, item);
    }
    std::fs::write(path, document.to_string()).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Sets `name` to the value of `item`. The comment written after the old value stays after the
/// new one.
fn set_keeping_comment(table: &mut Table, name: &str, item: &Item) {
    let old_decor = table
        .get(name)
        .and_then(Item::as_value)
        .map(|old| old.decor().clone());
    table.insert(name, item.clone());
    let new_value = table.get_mut(name).and_then(Item::as_value_mut);
    if let (Some(decor), Some(value)) = (old_decor, new_value) {
        *value.decor_mut() = decor;
    }
}
