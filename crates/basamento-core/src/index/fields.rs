//! The fields of the documents in the index: how they are written, and the summary of their
//! values that `collections` lists.

use std::collections::BTreeMap;

use rusqlite::{params, types::Value as Sql, Transaction};

use super::{filter_sql, Index};
use crate::contract::FieldSummary;
use crate::error::Result;
use crate::filter;
use crate::frontmatter::Field;

impl Index {
    /// The fields of the documents: for each name and kind, its ten most frequent values (ties
    /// in alphabetical order) and whether there are more.
    pub fn fields_summary(&self) -> Result<Vec<FieldSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT name, kind, text, num, count(DISTINCT file) FROM fields
             GROUP BY name, kind, text, num",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SummaryRow {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    text: row.get(2)?,
                    num: row.get(3)?,
                    files: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(summarize(rows))
    }
}

/// One row of `fields_summary`: a field, a kind, a value and the number of files that have it.
struct SummaryRow {
    name: String,
    kind: String,
    text: Option<String>,
    num: Option<Sql>,
    files: i64,
}

/// Groups the rows of `fields_summary` by field and kind; each keeps its ten most frequent
/// values, most frequent first and then alphabetical, and says whether there are more.
fn summarize(rows: Vec<SummaryRow>) -> Vec<FieldSummary> {
    let mut by_field: BTreeMap<(String, String), Vec<(String, usize)>> = BTreeMap::new();
    for row in rows {
        let value = display_of(&row.kind, row.text, row.num);
        let files = usize::try_from(row.files).unwrap_or(0);
        by_field
            .entry((row.name, row.kind))
            .or_default()
            .push((value, files));
    }
    by_field
        .into_iter()
        .map(|((name, kind), mut values)| {
            values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let more = values.len() > SUMMARY_VALUES;
            FieldSummary {
                name,
                kind,
                values: values
                    .into_iter()
                    .take(SUMMARY_VALUES)
                    .map(|(value, _)| value)
                    .collect(),
                more,
            }
        })
        .collect()
}

/// How a stored value is shown: its text, `true` or `false`, a time in UTC, or a number.
fn display_of(kind: &str, text: Option<String>, num: Option<Sql>) -> String {
    match (kind, num) {
        ("text", _) => text.unwrap_or_default(),
        ("bool", Some(Sql::Integer(flag))) => (flag == 1).to_string(),
        ("time", Some(Sql::Integer(ns))) => filter::time_text(ns),
        (_, Some(Sql::Real(number))) => number.to_string(),
        (_, Some(Sql::Integer(number))) => number.to_string(),
        _ => String::new(),
    }
}

/// Adds the rows of one file's fields: one row per value, a list giving one row per element.
pub(super) fn insert_fields(tx: &Transaction<'_>, file: &str, fields: &[Field]) -> Result<()> {
    for field in fields {
        for value in &field.values {
            let (kind, text, num) = filter_sql::stored_parts(value);
            tx.execute(
                "INSERT INTO fields (file, name, kind, is_list, text, num)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![file, field.name, kind, field.list, text, num],
            )?;
        }
    }
    Ok(())
}

/// How many values `collections` lists for a field.
pub(crate) const SUMMARY_VALUES: usize = 10;
