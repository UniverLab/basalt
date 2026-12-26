//! `frontmatter`: the YAML block at the top of a Markdown file. Its fields are read for
//! `query --where`; the block itself is blanked out of the text, so it never reaches a passage.
//! Only text, numbers, dates, true or false, and lists of them are read; nested values are
//! left out.

use serde::{Deserialize, Serialize};
use yaml_rust2::{Yaml, YamlLoader};

use crate::filter::{self, Value};

/// The line that opens and closes the block.
const DELIMITER: &str = "---";

/// One field of a document: its name, whether it is a list, and its values. A single value is
/// one element; a list gives one per element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    /// Field name as written in the block.
    pub name: String,
    /// Whether the field holds a list of values.
    pub list: bool,
    /// Values seen for the field.
    pub values: Vec<Value>,
}

/// Reads the block at the top of `text`. Returns the fields (or the reason the block cannot be
/// read) and the text with the block's lines emptied, line breaks kept, so line numbers do not
/// move. A text without a block gives no fields and is returned as it is.
pub fn split(text: &str) -> (Result<Vec<Field>, String>, String) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let Some(close) = block_end(&lines) else {
        return (Ok(Vec::new()), text.to_owned());
    };
    let block: String = lines.iter().skip(1).take(close - 1).copied().collect();
    let rest: String = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if i <= close {
                blank(line)
            } else {
                (*line).to_owned()
            }
        })
        .collect();
    (fields_of(&block), rest)
}

/// The index of the line that closes the block, when the text opens one on its first line.
fn block_end(lines: &[&str]) -> Option<usize> {
    if lines.first().map(|line| line.trim_end()) != Some(DELIMITER) {
        return None;
    }
    lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim_end() == DELIMITER)
        .map(|(i, _)| i)
}

/// What a line becomes when the block is removed: its line break, if it had one.
fn blank(line: &str) -> String {
    if line.ends_with('\n') {
        "\n".to_owned()
    } else {
        String::new()
    }
}

/// The fields of a YAML block. A block that is not a mapping, or does not parse, is an error.
fn fields_of(block: &str) -> Result<Vec<Field>, String> {
    let docs = YamlLoader::load_from_str(block).map_err(|err| err.to_string())?;
    let Some(doc) = docs.first() else {
        return Ok(Vec::new());
    };
    let Yaml::Hash(map) = doc else {
        return Err("the block is not a mapping of fields".to_owned());
    };
    Ok(map
        .iter()
        .filter_map(|(key, value)| {
            let Yaml::String(name) = key else {
                return None;
            };
            field_of(name, value)
        })
        .collect())
}

/// One field from its name and YAML value, or `None` when the field is left out.
fn field_of(name: &str, value: &Yaml) -> Option<Field> {
    if !filter::is_field_name(name) {
        return None;
    }
    if let Yaml::Array(items) = value {
        let values: Option<Vec<Value>> = items.iter().map(scalar_of).collect();
        return values.map(|values| Field {
            name: name.to_owned(),
            list: true,
            values,
        });
    }
    scalar_of(value).map(|value| Field {
        name: name.to_owned(),
        list: false,
        values: vec![value],
    })
}

/// The value of a YAML scalar: text, a number, a date, or true or false. Anything else
/// (a mapping, a list inside a list, an empty value) is `None`.
fn scalar_of(value: &Yaml) -> Option<Value> {
    match value {
        Yaml::Boolean(flag) => Some(Value::Bool(*flag)),
        Yaml::Integer(number) => format!("{number}").parse().ok().map(Value::Num),
        Yaml::Real(text) => text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::Num),
        Yaml::String(text) => Some(match filter::date_of(text) {
            Some(Value::Day(start, _)) => Value::Time(start),
            Some(instant @ Value::Time(_)) => instant,
            _ => Value::Text(text.clone()),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_gives_its_fields_and_is_blanked_keeping_the_lines() {
        let text = "---\nstatus: open\ncount: 3\n---\nBody line\n";
        let (fields, rest) = split(text);
        let fields = fields.expect("readable");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].values, vec![Value::Text("open".to_owned())]);
        assert_eq!(fields[1].values, vec![Value::Num(3.0)]);
        assert_eq!(rest, "\n\n\n\nBody line\n");
    }

    #[test]
    fn lists_and_dates_are_read_and_nested_values_are_left_out() {
        let text = "---\ntags: [a, b]\nday: 2026-01-31\nnested: {x: 1}\n---\n";
        let fields = split(text).0.expect("readable");
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["tags", "day"]);
        assert!(fields[0].list);
        assert!(matches!(fields[1].values[0], Value::Time(_)));
    }

    #[test]
    fn a_text_without_a_block_is_left_as_it_is() {
        let (fields, rest) = split("# Title\n---\nnot a block\n");
        assert_eq!(fields, Ok(Vec::new()));
        assert_eq!(rest, "# Title\n---\nnot a block\n");
    }

    #[test]
    fn a_block_that_does_not_parse_is_reported_and_still_removed() {
        let (fields, rest) = split("---\nkey: [unclosed\n---\nText\n");
        assert!(fields.is_err());
        assert_eq!(rest, "\n\n\nText\n");
    }
}
