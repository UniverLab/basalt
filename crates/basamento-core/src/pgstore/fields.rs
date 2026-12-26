//! The fields of the documents in the Postgres store: the summary of their values that
//! `collections` lists, and whether a field exists.

use std::collections::BTreeMap;

use postgres::Client;

use super::store::{db_error, PgStore};
use super::write::table;
use crate::contract::FieldSummary;
use crate::error::Result;
use crate::filter;

/// How many values the summary lists for a field.
const SUMMARY_VALUES: usize = 10;

/// The fields of the documents: for each name and kind, its ten most frequent values (ties in
/// alphabetical order) and whether there are more.
pub fn summary(client: &mut Client, store: &PgStore) -> Result<Vec<FieldSummary>> {
    let sql = format!(
        "SELECT name, kind, text, num, count(DISTINCT file) FROM {}
         WHERE collection = $1 GROUP BY name, kind, text, num",
        table(store.schema(), "fields")
    );
    let rows = client
        .query(&sql, &[&store.collection()])
        .map_err(|err| db_error(&err))?;
    let mut by_field: BTreeMap<(String, String), Vec<(String, usize)>> = BTreeMap::new();
    for row in &rows {
        let name: String = row.get(0);
        let kind: String = row.get(1);
        let text: Option<String> = row.get(2);
        let num: Option<f64> = row.get(3);
        let files: i64 = row.get(4);
        let value = display_of(&kind, text, num);
        by_field
            .entry((name, kind))
            .or_default()
            .push((value, usize::try_from(files).unwrap_or(0)));
    }
    Ok(by_field
        .into_iter()
        .map(|((name, kind), values)| field(name, kind, values))
        .collect())
}

/// Whether any document of the collection has a field with this name.
pub fn exists(client: &mut Client, store: &PgStore, name: &str) -> Result<bool> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM {} WHERE collection = $1 AND name = $2)",
        table(store.schema(), "fields")
    );
    let row = client
        .query_one(&sql, &[&store.collection(), &name])
        .map_err(|err| db_error(&err))?;
    Ok(row.get(0))
}

/// One field's summary: its values, most frequent first (ties alphabetical), at most ten.
fn field(name: String, kind: String, mut values: Vec<(String, usize)>) -> FieldSummary {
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
}

/// How a stored value is shown: its text, `true` or `false`, a time in UTC, or a number.
fn display_of(kind: &str, text: Option<String>, num: Option<f64>) -> String {
    match (kind, num) {
        ("text", _) => text.unwrap_or_default(),
        ("bool", Some(flag)) => (flag == 1.0).to_string(),
        // The double holds the nanoseconds to about 256 ns; the display is to the second.
        ("time", Some(ns)) => filter::time_text(whole_ns(ns)),
        (_, Some(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// The stored nanoseconds as a whole number, for display. The double is rounded first; a value
/// outside the range of `i64` (never stored, as the writes clamp) is shown as zero.
fn whole_ns(ns: f64) -> i64 {
    format!("{ns:.0}").parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_shown_by_their_kind() {
        assert_eq!(display_of("text", Some("a".into()), None), "a");
        assert_eq!(display_of("bool", None, Some(1.0)), "true");
        assert_eq!(display_of("num", None, Some(2.5)), "2.5");
    }

    #[test]
    fn the_summary_keeps_ten_values_and_says_when_there_are_more() {
        let values: Vec<(String, usize)> = (0..12).map(|n| (format!("v{n:02}"), 1)).collect();
        let summary = field("tag".into(), "text".into(), values);
        assert_eq!(summary.values.len(), SUMMARY_VALUES);
        assert!(summary.more);
    }
}
