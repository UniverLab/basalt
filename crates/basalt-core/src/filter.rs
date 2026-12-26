//! `filter`: the conditions of `query --where`. One parser turns the text into a small tree
//! ([`Filter`]); each store translates that tree into its own query. Nothing here touches a
//! database, and a name or a value only ever reaches a store as data.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// An example of a valid condition, printed with a refusal.
pub const EXAMPLE: &str = "path ~ \"notes/**\" and modified >= 2026-01-01 and status = \"open\"";

/// Nanoseconds in one day.
const DAY_NS: i128 = 86_400_000_000_000;

/// The conditions of one query, all of which must hold (`and`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    /// Conditions that must all hold.
    pub conds: Vec<Cond>,
}

impl Filter {
    /// Whether the filter has no conditions, so it keeps every passage.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.conds.is_empty()
    }
}

/// One condition: a field, an operator and the value it compares with.
#[derive(Debug, Clone, PartialEq)]
pub struct Cond {
    /// Field the condition reads.
    pub field: Field,
    /// Comparison to make.
    pub op: Op,
    /// Value compared against.
    pub value: Value,
}

/// What a condition compares: a built-in of the passage's file, or a field of its document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    /// The path of the file, relative to the collection root.
    Path,
    /// The extension of the file, without the dot.
    Ext,
    /// The modification time of the file, or the date the service gives for a remote file.
    Modified,
    /// A field of the document's YAML block, by name.
    Doc(String),
}

/// The operators of a condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Greater than or equal.
    Ge,
    /// Less than or equal.
    Le,
    /// True when one element of a list field is equal to the value.
    Has,
    /// A glob on the path: `*` stops at `/`, `**` does not.
    Glob,
}

/// A value of a condition, or of a field of a document. A plain date in a query is
/// [`Value::Day`]: the whole day, in UTC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    /// A text value.
    Text(String),
    /// A number.
    Num(f64),
    /// A true or false value.
    Bool(bool),
    /// An instant, in nanoseconds since the Unix epoch, in UTC.
    Time(i128),
    /// A whole day: the first and the last nanosecond of it, both included.
    Day(i128, i128),
}

impl Value {
    /// The bounds of a date value: the instant itself, or the first and last nanosecond of a day.
    #[must_use]
    pub fn bounds(&self) -> Option<(i128, i128)> {
        match *self {
            Self::Time(at) => Some((at, at)),
            Self::Day(start, end) => Some((start, end)),
            _ => None,
        }
    }
}

/// Parses the text of `query --where`. Conditions are joined by `and`; anything else is refused
/// with the position of the first wrong part and an example.
pub fn parse(text: &str) -> Result<Filter> {
    let tokens = tokens(text)?;
    let mut conds = Vec::new();
    let mut group: Vec<(usize, usize)> = Vec::new();
    for (start, end) in tokens {
        if text.get(start..end) == Some("and") {
            conds.push(condition(text, &group, start)?);
            group.clear();
        } else {
            group.push((start, end));
        }
    }
    conds.push(condition(text, &group, text.len())?);
    Ok(Filter { conds })
}

/// Splits the text at spaces outside double quotes: each token is a byte range of `text`.
fn tokens(text: &str) -> Result<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    for (at, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if let Some(from) = start.take() {
                out.push((from, at));
            }
        } else if start.is_none() {
            start = Some(at);
        }
    }
    if quoted {
        return Err(refuse(text, text.len(), "a quote is not closed"));
    }
    if let Some(from) = start {
        out.push((from, text.len()));
    }
    Ok(out)
}

/// Builds one condition from the tokens between two `and`s. `at` is where the group ends.
fn condition(text: &str, group: &[(usize, usize)], at: usize) -> Result<Cond> {
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        return Err(refuse(text, at, "a condition is missing"));
    };
    let whole = text.get(first.0..last.1).unwrap_or("");
    parse_cond(whole, first.0, text)
}

/// Parses `whole`, a condition whose first byte is at `base` in `text` (for the positions).
fn parse_cond(whole: &str, base: usize, text: &str) -> Result<Cond> {
    let name_len = whole
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .unwrap_or(whole.len());
    let name = whole.get(..name_len).unwrap_or("");
    let Some(field) = field_of(name) else {
        return Err(refuse(
            text,
            base,
            "a field name is letters, digits, _ and -, starting with a letter; \
             write meta.NAME for a field named like a built-in",
        ));
    };
    let after = whole.get(name_len..).unwrap_or("");
    let body = after.trim_start();
    let value_at = base + name_len + (after.len() - body.len());
    let (op, op_len) = operator(body).ok_or_else(|| {
        refuse(
            text,
            value_at,
            "expected =, !=, >=, <=, ~ or has after the field",
        )
    })?;
    let raw = body.get(op_len..).unwrap_or("").trim();
    if raw.is_empty() {
        return Err(refuse(text, value_at + op_len, "a value is missing"));
    }
    let value =
        value_of(&field, op, raw).map_err(|message| refuse(text, value_at + op_len, message))?;
    Ok(Cond { field, op, value })
}

/// The operator at the start of `body`, and its length in bytes.
fn operator(body: &str) -> Option<(Op, usize)> {
    if body.starts_with(">=") {
        Some((Op::Ge, 2))
    } else if body.starts_with("<=") {
        Some((Op::Le, 2))
    } else if body.starts_with("!=") {
        Some((Op::Ne, 2))
    } else if body.starts_with('=') {
        Some((Op::Eq, 1))
    } else if body.starts_with('~') {
        Some((Op::Glob, 1))
    } else if body.starts_with("has") && body.chars().nth(3).is_some_and(char::is_whitespace) {
        Some((Op::Has, 3))
    } else {
        None
    }
}

/// The field a name stands for, or `None` when the name is not allowed. A name that contains
/// `--` is refused: it would read as a comment.
fn field_of(name: &str) -> Option<Field> {
    if name.contains("--") {
        return None;
    }
    if let Some(rest) = name.strip_prefix("meta.") {
        return doc_name(rest).then(|| Field::Doc(rest.to_owned()));
    }
    match name {
        "path" => Some(Field::Path),
        "ext" => Some(Field::Ext),
        "modified" => Some(Field::Modified),
        _ => doc_name(name).then(|| Field::Doc(name.to_owned())),
    }
}

/// Whether `name` may name a field: the rule of [`doc_name`], shared with the frontmatter.
#[must_use]
pub fn is_field_name(name: &str) -> bool {
    doc_name(name)
}

/// Whether `name` is a field name: a letter, then up to 63 letters, digits, `_` or `-`.
fn doc_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The value of a condition, checked against its field and operator.
fn value_of(field: &Field, op: Op, raw: &str) -> std::result::Result<Value, &'static str> {
    match field {
        Field::Path => match op {
            Op::Eq | Op::Glob => Ok(Value::Text(text_of(raw)?)),
            _ => Err("path takes = or ~"),
        },
        Field::Ext => match op {
            Op::Eq => Ok(Value::Text(text_of(raw)?)),
            _ => Err("ext takes ="),
        },
        Field::Modified => match op {
            Op::Ge | Op::Le => date_of(raw).ok_or("modified takes a date: 2026-01-31 or RFC 3339"),
            _ => Err("modified takes >= or <="),
        },
        Field::Doc(_) => {
            if op == Op::Glob {
                return Err("~ is for path only");
            }
            let value = typed_of(raw)?;
            let ordered = matches!(value, Value::Num(_) | Value::Time(_) | Value::Day(_, _));
            if matches!(op, Op::Ge | Op::Le) && !ordered {
                return Err(">= and <= compare numbers and dates only");
            }
            Ok(value)
        }
    }
}

/// A quoted text, or a bare one without quotes inside.
fn text_of(raw: &str) -> std::result::Result<String, &'static str> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(raw);
    if inner.contains('"') {
        return Err("a quote may only open and close a value");
    }
    Ok(inner.to_owned())
}

/// The typed value of a field comparison: quotes make text; otherwise `true`/`false`, a number,
/// a date, or else the bare text.
fn typed_of(raw: &str) -> std::result::Result<Value, &'static str> {
    if let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return text_of(&format!("\"{inner}\"")).map(Value::Text);
    }
    match raw {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if let Some(date) = date_of(raw) {
        return Ok(date);
    }
    if raw.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')) {
        if let Ok(number) = raw.parse::<f64>() {
            if number.is_finite() {
                return Ok(Value::Num(number));
            }
        }
    }
    text_of(raw).map(Value::Text)
}

/// A date: `YYYY-MM-DD` (the whole day, UTC) or an RFC 3339 instant. `None` for anything else.
#[must_use]
pub fn date_of(raw: &str) -> Option<Value> {
    if let Some((date, time)) = raw.split_once('T') {
        let day = days_of(date)?;
        return instant_of(day, time).map(Value::Time);
    }
    let day = days_of(raw)?;
    let start = i128::from(day) * DAY_NS;
    Some(Value::Day(start, start + DAY_NS - 1))
}

/// Days since 1970-01-01 of a `YYYY-MM-DD` date that exists.
fn days_of(date: &str) -> Option<i64> {
    let parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return None;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    if ![year, month, day]
        .iter()
        .all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let (y, m, d) = (
        year.parse::<i64>().ok()?,
        month.parse::<i64>().ok()?,
        day.parse::<i64>().ok()?,
    );
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// Nanoseconds of an RFC 3339 time (after the `T`) on day `day`, with its zone.
fn instant_of(day: i64, time: &str) -> Option<i128> {
    let (clock, offset) = match time.strip_suffix('Z') {
        Some(clock) => (clock, 0),
        None => {
            let at = time.rfind(['+', '-'])?;
            let (clock, zone) = time.split_at(at);
            (clock, zone_seconds(zone)?)
        }
    };
    let (hms, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let parts: Vec<&str> = hms.split(':').collect();
    let [h, m, s] = parts.as_slice() else {
        return None;
    };
    let (h, m, s) = (
        h.parse::<i64>().ok()?,
        m.parse::<i64>().ok()?,
        s.parse::<i64>().ok()?,
    );
    if h > 23 || m > 59 || s > 60 || fraction.len() > 9 {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let nanos: i128 = format!("{fraction:0<9}").parse().ok()?;
    let seconds = i128::from(day) * 86_400 + i128::from(h * 3600 + m * 60 + s) - offset;
    Some(seconds * 1_000_000_000 + nanos)
}

/// The offset of `+HH:MM` or `-HH:MM` in seconds, signed.
fn zone_seconds(zone: &str) -> Option<i128> {
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = zone.get(1..)?.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let total = hours.parse::<i128>().ok()? * 3600 + minutes.parse::<i128>().ok()? * 60;
    Some(sign * total)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian calendar).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A stored instant, shown in UTC as `YYYY-MM-DDTHH:MM:SSZ` (the fraction of a second is dropped).
#[must_use]
pub fn time_text(ns: i64) -> String {
    let secs = ns.div_euclid(1_000_000_000);
    let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_of_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// The civil date (year, month, day) of a day count since 1970-01-01.
fn civil_of_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Whether `path` matches `pattern`: `*` matches any text inside one folder level, `**` any
/// text, folder separators included.
#[must_use]
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let path: Vec<char> = path.chars().collect();
    matches_at(&pattern, &path)
}

fn matches_at(pattern: &[char], path: &[char]) -> bool {
    let Some((&first, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    match first {
        '*' => {
            let double = rest.first() == Some(&'*');
            let rest = if double {
                let after = rest.get(1..).unwrap_or(&[]);
                after.strip_prefix(&['/']).unwrap_or(after)
            } else {
                rest
            };
            let reach = |i: &usize| double || *i == 0 || path.get(*i - 1) != Some(&'/');
            (0..=path.len())
                .take_while(reach)
                .any(|i| path.get(i..).is_some_and(|tail| matches_at(rest, tail)))
        }
        literal => match path.split_first() {
            Some((&c, tail)) if c == literal => matches_at(rest, tail),
            _ => false,
        },
    }
}

/// The error of a refusal: the column of the wrong part, what is wrong, and an example.
fn refuse(text: &str, at: usize, message: &str) -> Error {
    let column = text.get(..at).map_or(0, |before| before.chars().count()) + 1;
    Error::BadFilter {
        column,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_joined_by_and_parse_in_order() {
        let filter = parse("ext = md and path ~ \"notes/**\"").expect("parses");
        assert_eq!(filter.conds.len(), 2);
        assert_eq!(filter.conds[0].field, Field::Ext);
        assert_eq!(filter.conds[1].op, Op::Glob);
    }

    #[test]
    fn a_quoted_value_keeps_its_spaces_and_and() {
        let filter = parse("title = \"this and that\"").expect("parses");
        assert_eq!(
            filter.conds[0].value,
            Value::Text("this and that".to_owned())
        );
    }

    #[test]
    fn names_with_quotes_semicolons_or_comments_are_refused() {
        for text in ["a\"b = 1", "a;drop = 1", "a--b = 1", "a'b = 1"] {
            assert!(parse(text).is_err(), "{text} must be refused");
        }
    }

    #[test]
    fn meta_reaches_a_field_named_like_a_built_in() {
        let filter = parse("meta.path = \"x\"").expect("parses");
        assert_eq!(filter.conds[0].field, Field::Doc("path".to_owned()));
    }

    #[test]
    fn a_plain_date_covers_the_whole_day() {
        let filter = parse("modified >= 2026-01-31").expect("parses");
        let Value::Day(start, end) = filter.conds[0].value else {
            panic!("a day");
        };
        assert_eq!(end - start, DAY_NS - 1);
        assert_eq!(start / DAY_NS, 20_484);
    }

    #[test]
    fn rfc3339_instants_are_read_in_utc() {
        assert_eq!(date_of("1970-01-01T01:00:00+01:00"), Some(Value::Time(0)),);
        assert_eq!(
            date_of("1970-01-01T00:00:00.5Z"),
            Some(Value::Time(500_000_000))
        );
    }

    #[test]
    fn impossible_dates_are_not_dates() {
        assert_eq!(date_of("2026-02-30"), None);
        assert_eq!(date_of("2026-13-01"), None);
    }

    #[test]
    fn values_have_the_type_of_their_yaml_form() {
        assert_eq!(typed_of("true"), Ok(Value::Bool(true)));
        assert_eq!(typed_of("3.5"), Ok(Value::Num(3.5)));
        assert_eq!(typed_of("\"3.5\""), Ok(Value::Text("3.5".to_owned())));
        assert_eq!(typed_of("open"), Ok(Value::Text("open".to_owned())));
    }

    #[test]
    fn ordering_on_text_is_refused_with_its_position() {
        let err = parse("status >= \"open\"").expect_err("refused");
        let Error::BadFilter { column, .. } = err else {
            panic!("a bad filter");
        };
        assert_eq!(column, 10);
    }

    #[test]
    fn a_missing_part_is_refused() {
        assert!(parse("").is_err());
        assert!(parse("ext =").is_err());
        assert!(parse("ext = md and").is_err());
        assert!(parse("path = \"open").is_err());
    }

    #[test]
    fn stored_instants_show_in_utc() {
        assert_eq!(time_text(0), "1970-01-01T00:00:00Z");
        assert_eq!(time_text(1_769_817_600_000_000_000), "2026-01-31T00:00:00Z");
    }

    #[test]
    fn globs_stop_single_stars_at_slashes() {
        assert!(glob_match("notes/*.md", "notes/a.md"));
        assert!(!glob_match("notes/*.md", "notes/x/a.md"));
        assert!(glob_match("notes/**", "notes/x/a.md"));
        assert!(glob_match("notes/**/a.md", "notes/a.md"));
        assert!(!glob_match("notes/**", "other/a.md"));
    }
}
