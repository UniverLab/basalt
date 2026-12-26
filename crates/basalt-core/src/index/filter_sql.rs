//! Translates a [`Filter`] into the SQL of the index. The shape of each condition is fixed
//! here; a field name and every value reach the database only as parameters. The built-in
//! conditions (`path`, `ext`, `modified`) are decided in Rust over the file records and reach
//! the database as one JSON list of paths.

use rusqlite::types::Value as Sql;

use crate::error::{Error, Result};
use crate::filter::{glob_match, Cond, Field, Filter, Op, Value};

/// A condition over `passages`, as SQL with `?` placeholders and their values in order.
#[derive(Debug, Clone, PartialEq)]
pub struct Clause {
    /// SQL text of the condition.
    pub sql: String,
    /// Values bound to the placeholders.
    pub params: Vec<Sql>,
}

/// The clause of `filter`, or `None` when it has no conditions. `files` holds the path and the
/// modification time of every file in the index.
pub fn translate(filter: &Filter, files: &[(String, i64)]) -> Result<Option<Clause>> {
    if filter.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(filter.conds.len());
    let mut params = Vec::new();
    for cond in &filter.conds {
        let (sql, values) = cond_sql(cond, files)?;
        parts.push(format!("({sql})"));
        params.extend(values);
    }
    Ok(Some(Clause {
        sql: parts.join(" AND "),
        params,
    }))
}

fn cond_sql(cond: &Cond, files: &[(String, i64)]) -> Result<(String, Vec<Sql>)> {
    match &cond.field {
        Field::Doc(name) => Ok(doc_sql(name, cond)),
        builtin => {
            let paths: Vec<&str> = files
                .iter()
                .filter(|(path, mtime)| builtin_matches(builtin, cond, path, *mtime))
                .map(|(path, _)| path.as_str())
                .collect();
            let json = serde_json::to_string(&paths)
                .map_err(|err| Error::Internal(format!("paths of a filter: {err}")))?;
            Ok((
                "passages.file IN (SELECT value FROM json_each(?))".to_owned(),
                vec![Sql::Text(json)],
            ))
        }
    }
}

/// Whether a file with this path and modification time meets a built-in condition.
fn builtin_matches(field: &Field, cond: &Cond, path: &str, mtime: i64) -> bool {
    match (field, &cond.value, cond.op) {
        (Field::Path, Value::Text(text), Op::Eq) => path == text,
        (Field::Path, Value::Text(pattern), Op::Glob) => glob_match(pattern, path),
        (Field::Ext, Value::Text(ext), _) => {
            std::path::Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                == Some(ext)
        }
        (Field::Modified, value, Op::Ge) => value
            .bounds()
            .is_some_and(|(lo, _)| i128::from(mtime) >= lo),
        (Field::Modified, value, Op::Le) => value
            .bounds()
            .is_some_and(|(_, hi)| i128::from(mtime) <= hi),
        _ => false,
    }
}

/// The SQL of a condition on a field of a document. The document has the field with the kind of
/// the value, and one of its values (or, for a list, one element) passes the test.
fn doc_sql(name: &str, cond: &Cond) -> (String, Vec<Sql>) {
    let (kind, column, mut values) = typed_params(&cond.value);
    let day = matches!(cond.value, Value::Day(..));
    let test = match (cond.op, day) {
        (Op::Has, true) => "num BETWEEN ? AND ?".to_owned(),
        (Op::Has, false) => format!("{column} = ?"),
        (Op::Eq, true) => "is_list = 0 AND num BETWEEN ? AND ?".to_owned(),
        (Op::Ne, true) => "is_list = 0 AND NOT (num BETWEEN ? AND ?)".to_owned(),
        (Op::Ge, true) => {
            values.truncate(1);
            "is_list = 0 AND num >= ?".to_owned()
        }
        (Op::Le, true) => {
            values.remove(0);
            "is_list = 0 AND num <= ?".to_owned()
        }
        (Op::Eq, false) => format!("is_list = 0 AND {column} = ?"),
        (Op::Ne, false) => format!("is_list = 0 AND {column} <> ?"),
        (Op::Ge, false) => "is_list = 0 AND num >= ?".to_owned(),
        (Op::Le, false) => "is_list = 0 AND num <= ?".to_owned(),
        // `~` is for paths only: the parser refuses it on a field, so nothing matches.
        (Op::Glob, _) => "0".to_owned(),
    };
    let sql = format!(
        "passages.file IN (SELECT file FROM fields WHERE name = ? AND kind = ? AND {test})"
    );
    let mut params = vec![Sql::Text(name.to_owned()), Sql::Text(kind.to_owned())];
    params.extend(values);
    (sql, params)
}

/// The kind, the column that holds the value, and the parameters of a value.
fn typed_params(value: &Value) -> (&'static str, &'static str, Vec<Sql>) {
    match value {
        Value::Text(text) => ("text", "text", vec![Sql::Text(text.clone())]),
        Value::Num(number) => ("num", "num", vec![Sql::Real(*number)]),
        Value::Bool(flag) => ("bool", "num", vec![Sql::Integer(i64::from(*flag))]),
        Value::Time(at) => ("time", "num", vec![Sql::Integer(stored_ns(*at))]),
        Value::Day(start, end) => (
            "time",
            "num",
            vec![
                Sql::Integer(stored_ns(*start)),
                Sql::Integer(stored_ns(*end)),
            ],
        ),
    }
}

/// A stored instant: nanoseconds since the Unix epoch, clamped to what SQLite keeps.
#[must_use]
pub fn stored_ns(at: i128) -> i64 {
    i64::try_from(at.clamp(i128::from(i64::MIN), i128::from(i64::MAX))).unwrap_or(0)
}

/// The kind, text and number stored for one field value: a text keeps its text; a number, a
/// date or a bool keeps its number; a bool is 0 or 1.
#[must_use]
pub fn stored_parts(value: &Value) -> (&'static str, Option<String>, Option<Sql>) {
    match value {
        Value::Text(text) => ("text", Some(text.clone()), None),
        Value::Num(number) => ("num", None, Some(Sql::Real(*number))),
        Value::Bool(flag) => ("bool", None, Some(Sql::Integer(i64::from(*flag)))),
        Value::Time(at) => ("time", None, Some(Sql::Integer(stored_ns(*at)))),
        Value::Day(start, _) => ("time", None, Some(Sql::Integer(stored_ns(*start)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::parse;

    #[test]
    fn names_and_values_are_parameters_never_text_of_the_sql() {
        let filter = parse("meta.status = \"x'; DROP TABLE passages; --\"").expect("parses");
        let clause = translate(&filter, &[])
            .expect("translates")
            .expect("a clause");
        assert!(!clause.sql.contains("DROP"));
        assert!(!clause.sql.contains("status"));
        assert_eq!(clause.params.len(), 3);
    }

    #[test]
    fn an_empty_filter_has_no_clause() {
        assert_eq!(
            translate(&Filter::default(), &[]).expect("translates"),
            None
        );
    }

    #[test]
    fn built_in_conditions_are_decided_over_the_files() {
        let filter = parse("ext = md").expect("parses");
        let files = vec![("a.md".to_owned(), 0), ("b.txt".to_owned(), 0)];
        let clause = translate(&filter, &files)
            .expect("translates")
            .expect("a clause");
        assert_eq!(clause.params, vec![Sql::Text("[\"a.md\"]".to_owned())]);
    }
}
