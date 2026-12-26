//! Translates a [`Filter`] into the Postgres SQL of the passages. Every value and every field
//! name reaches the server as a parameter (`$n`); only the fixed shape of each condition is text.
//! The built-in conditions (`path`, `ext`, `modified`) are decided in Rust over the file records
//! and reach the server as one list of paths.

use postgres::types::ToSql;

use crate::error::{Error, Result};
use crate::filter::{glob_match, Cond, Field, Filter, Op, Value};

/// A condition with its parameters, ready to be joined into a `WHERE`.
pub struct Clause {
    /// SQL text of the condition.
    pub sql: String,
    /// Values bound to the placeholders.
    pub params: Vec<Box<dyn ToSql + Sync>>,
}

impl Clause {
    /// No condition and no parameters: the filter keeps every passage.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            sql: String::new(),
            params: Vec::new(),
        }
    }

    /// The condition as ` AND (...)` for a `WHERE`, or nothing when there is none.
    #[must_use]
    pub fn and_sql(&self) -> String {
        if self.sql.is_empty() {
            String::new()
        } else {
            format!(" AND ({})", self.sql)
        }
    }
}

/// The clause of `filter` for passages of the collection aliased `p`, numbering its parameters
/// from `first`. `None` when the filter has no conditions. `files` holds the path and the
/// modification time of every file of the collection.
pub fn translate(
    schema: &str,
    filter: &Filter,
    files: &[(String, i64)],
    first: usize,
) -> Result<Option<Clause>> {
    if filter.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(filter.conds.len());
    let mut params: Vec<Box<dyn ToSql + Sync>> = Vec::new();
    for cond in &filter.conds {
        let (sql, values) = cond_sql(schema, cond, files)?;
        parts.push(format!("({sql})"));
        params.extend(values);
    }
    let sql = number(&parts.join(" AND "), first);
    Ok(Some(Clause { sql, params }))
}

/// Replaces each `?` of `sql` with `$n`, counting from `first`.
pub fn number(sql: &str, first: usize) -> String {
    let mut next = first;
    let mut out = String::with_capacity(sql.len() + 8);
    for ch in sql.chars() {
        if ch == '?' {
            out.push_str(&format!("${next}"));
            next += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn cond_sql(
    schema: &str,
    cond: &Cond,
    files: &[(String, i64)],
) -> Result<(String, Vec<Box<dyn ToSql + Sync>>)> {
    match &cond.field {
        Field::Doc(name) => Ok(doc_sql(schema, name, cond)),
        builtin => {
            let paths: Vec<String> = files
                .iter()
                .filter(|(path, mtime)| builtin_matches(builtin, cond, path, *mtime))
                .map(|(path, _)| path.clone())
                .collect();
            Ok((
                "p.file = ANY(?)".to_owned(),
                vec![Box::new(paths) as Box<dyn ToSql + Sync>],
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

/// The SQL of a condition on a field of a document: one of the document's values (or one
/// element of a list) passes the test.
fn doc_sql(schema: &str, name: &str, cond: &Cond) -> (String, Vec<Box<dyn ToSql + Sync>>) {
    let (kind, column, mut values) = typed_params(&cond.value);
    let day = matches!(cond.value, Value::Day(..));
    let test = match (cond.op, day) {
        (Op::Has, true) => "num BETWEEN ? AND ?".to_owned(),
        (Op::Has, false) => format!("{column} = ?"),
        (Op::Eq, true) => "is_list = false AND num BETWEEN ? AND ?".to_owned(),
        (Op::Ne, true) => "is_list = false AND NOT (num BETWEEN ? AND ?)".to_owned(),
        (Op::Ge, true) => {
            values.truncate(1);
            "is_list = false AND num >= ?".to_owned()
        }
        (Op::Le, true) => {
            values.remove(0);
            "is_list = false AND num <= ?".to_owned()
        }
        (Op::Eq, false) => format!("is_list = false AND {column} = ?"),
        (Op::Ne, false) => format!("is_list = false AND {column} <> ?"),
        (Op::Ge, false) => "is_list = false AND num >= ?".to_owned(),
        (Op::Le, false) => "is_list = false AND num <= ?".to_owned(),
        // `~` is for paths only: the parser refuses it on a field, so nothing matches.
        (Op::Glob, _) => "false".to_owned(),
    };
    let sql = format!(
        "p.file IN (SELECT f.file FROM \"{schema}\".fields f WHERE f.collection = p.collection \
         AND f.name = ? AND f.kind = ? AND {test})"
    );
    let mut params: Vec<Box<dyn ToSql + Sync>> =
        vec![Box::new(name.to_owned()), Box::new(kind.to_owned())];
    params.extend(values);
    (sql, params)
}

/// The kind, the column that holds the value, and the parameters of a value.
fn typed_params(value: &Value) -> (&'static str, &'static str, Vec<Box<dyn ToSql + Sync>>) {
    match value {
        Value::Text(text) => ("text", "text", vec![Box::new(text.clone())]),
        Value::Num(number) => ("num", "num", vec![Box::new(*number)]),
        Value::Bool(flag) => ("bool", "num", vec![Box::new(f64::from(u8::from(*flag)))]),
        Value::Time(at) => ("time", "num", vec![Box::new(stored_ns(*at))]),
        Value::Day(start, end) => (
            "time",
            "num",
            vec![Box::new(stored_ns(*start)), Box::new(stored_ns(*end))],
        ),
    }
}

/// A stored instant: nanoseconds since the Unix epoch, as the `num` column keeps it.
///
/// Postgres keeps it in a double, which is exact to about 256 ns at today's dates; a condition
/// that falls within that of a boundary can differ from the SQLite index.
#[must_use]
pub fn stored_ns(at: i128) -> f64 {
    at.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as f64
}

/// The kind, text and number stored for one field value (the `num` column is a double).
#[must_use]
pub fn stored_parts(value: &Value) -> (&'static str, Option<String>, Option<f64>) {
    match value {
        Value::Text(text) => ("text", Some(text.clone()), None),
        Value::Num(number) => ("num", None, Some(*number)),
        Value::Bool(flag) => ("bool", None, Some(f64::from(u8::from(*flag)))),
        Value::Time(at) => ("time", None, Some(stored_ns(*at))),
        Value::Day(start, _) => ("time", None, Some(stored_ns(*start))),
    }
}

/// Converts a count to the `bigint` the database takes.
pub fn to_i64(n: usize) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Internal(format!("the number {n} is too large")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::parse;

    #[test]
    fn names_and_values_are_parameters_never_text_of_the_sql() {
        let filter = parse("meta.status = \"x'; DROP TABLE passages; --\"").expect("parses");
        let clause = translate("basamento", &filter, &[], 1)
            .expect("translates")
            .expect("a clause");
        assert!(!clause.sql.contains("DROP"));
        assert!(!clause.sql.contains("status"));
        assert_eq!(clause.params.len(), 3);
        assert!(clause.sql.contains("$1") && clause.sql.contains("$3"));
    }

    #[test]
    fn an_empty_filter_has_no_clause() {
        assert!(translate("basamento", &Filter::default(), &[], 1)
            .expect("translates")
            .is_none());
    }

    #[test]
    fn built_in_conditions_are_decided_over_the_files() {
        let filter = parse("ext = md").expect("parses");
        let files = vec![("a.md".to_owned(), 0), ("b.txt".to_owned(), 0)];
        let clause = translate("basamento", &filter, &files, 1)
            .expect("translates")
            .expect("a clause");
        assert!(clause.sql.contains("p.file = ANY($1)"), "{}", clause.sql);
        assert_eq!(clause.params.len(), 1);
    }

    #[test]
    fn numbering_starts_where_asked() {
        assert_eq!(number("a = ? AND b = ?", 4), "a = $4 AND b = $5");
    }

    fn doc_clause(text: &str) -> String {
        let filter = parse(text).expect("parses");
        translate("basamento", &filter, &[], 1)
            .expect("translates")
            .expect("a clause")
            .sql
    }

    #[test]
    fn document_numbers_compare_on_the_num_column() {
        assert!(doc_clause("meta.n = 5").contains("is_list = false AND num = $3"));
        assert!(doc_clause("meta.n != 5").contains("is_list = false AND num <> $3"));
        assert!(doc_clause("meta.n >= 5").contains("is_list = false AND num >= $3"));
        assert!(doc_clause("meta.n <= 5").contains("is_list = false AND num <= $3"));
        assert!(doc_clause("meta.n has 5").contains("num = $3"));
    }

    #[test]
    fn document_text_and_flags_compare_on_their_own_columns() {
        assert!(doc_clause("meta.s = \"a\"").contains("is_list = false AND text = $3"));
        assert!(doc_clause("meta.s != \"a\"").contains("is_list = false AND text <> $3"));
        assert!(doc_clause("meta.s has \"a\"").contains("text = $3"));
        assert!(doc_clause("meta.b = true").contains("is_list = false AND num = $3"));
    }

    #[test]
    fn document_days_compare_over_the_whole_day() {
        assert!(
            doc_clause("meta.d = 2026-01-31").contains("is_list = false AND num BETWEEN $3 AND $4")
        );
        assert!(doc_clause("meta.d != 2026-01-31").contains("NOT (num BETWEEN $3 AND $4)"));
        assert!(doc_clause("meta.d >= 2026-01-31").contains("is_list = false AND num >= $3"));
        assert!(doc_clause("meta.d <= 2026-01-31").contains("is_list = false AND num <= $3"));
        assert!(doc_clause("meta.d has 2026-01-31").contains("num BETWEEN $3 AND $4"));
    }

    #[test]
    fn stored_values_keep_their_kind_text_and_number() {
        assert_eq!(
            stored_parts(&Value::Text("a".to_owned())),
            ("text", Some("a".to_owned()), None)
        );
        assert_eq!(stored_parts(&Value::Num(2.5)), ("num", None, Some(2.5)));
        assert_eq!(stored_parts(&Value::Bool(true)), ("bool", None, Some(1.0)));
        assert_eq!(stored_parts(&Value::Bool(false)), ("bool", None, Some(0.0)));
        assert_eq!(stored_parts(&Value::Time(7)), ("time", None, Some(7.0)));
        assert_eq!(stored_parts(&Value::Day(7, 9)), ("time", None, Some(7.0)));
        assert_eq!(stored_ns(i128::MAX), i64::MAX as f64);
        assert_eq!(stored_ns(i128::MIN), i64::MIN as f64);
    }

    #[test]
    fn counts_beyond_the_bigint_are_an_internal_error() {
        assert_eq!(to_i64(42).expect("fits"), 42);
        let err = to_i64(usize::MAX).expect_err("too large");
        assert!(err.to_string().contains("too large"), "{err}");
    }

    #[test]
    fn built_in_paths_and_modification_times_are_decided_per_file() {
        let files = vec![
            ("notes/a.md".to_owned(), 10),
            ("other/b.txt".to_owned(), 20),
        ];
        let by_path = parse("path = \"notes/a.md\"").expect("parses");
        let clause = translate("basamento", &by_path, &files, 1)
            .expect("translates")
            .expect("a clause");
        assert!(clause.sql.contains("ANY"));
        let glob = parse("path ~ \"notes/**\"").expect("parses");
        assert!(translate("basamento", &glob, &files, 1)
            .expect("translates")
            .is_some());
        let before = parse("modified <= 2026-01-31").expect("parses");
        assert!(translate("basamento", &before, &files, 1)
            .expect("translates")
            .is_some());
    }
}
