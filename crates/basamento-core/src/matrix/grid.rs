//! The combinations of `[eval.matrix]`: every valid mix of the listed values, and the invalid
//! ones with the reason the settings check gives for them.

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Table, Value};

use crate::config::{self, read, Config};
use crate::error::{Error, Result};

/// One setting of a combination: `section.key` and the value it takes.
pub type Setting = (String, Value);

/// A combination the settings check accepts, with the resolved settings it runs with.
#[derive(Debug, Clone)]
pub struct Combo {
    /// Settings chosen for this combination.
    pub settings: Vec<Setting>,
    /// Config built from the settings.
    pub config: Config,
}

/// A combination the settings check refuses, with the reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Invalid {
    /// Settings of a combination that cannot run.
    pub settings: Vec<Setting>,
    /// Why the combination cannot run.
    pub reason: String,
}

/// Every combination of a matrix: the valid ones first, in order, then the invalid ones.
#[derive(Debug, Clone)]
pub struct Grid {
    /// Combinations that can run.
    pub valid: Vec<Combo>,
    /// Combinations that cannot run.
    pub invalid: Vec<Invalid>,
}

/// The number of combinations of `matrix`, or None when it does not fit in a `usize`.
#[must_use]
pub fn count(matrix: &BTreeMap<String, Vec<Value>>) -> Option<usize> {
    matrix
        .values()
        .try_fold(1usize, |total, values| total.checked_mul(values.len()))
}

/// The label of a combination: `chunk.strategy=fixed retrieve.alpha=0.5`.
#[must_use]
pub fn label(settings: &[Setting]) -> String {
    settings
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) => format!("{key}={text}"),
            other => format!("{key}={other}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The label of a combination as its row shows it: the settings, plus the PDF reader it reads
/// with when the matrix does not vary `parse.pdf` (the reader then comes from the base settings).
#[must_use]
pub fn combo_label(combo: &Combo) -> String {
    let text = label(&combo.settings);
    if combo.settings.iter().any(|(key, _)| key == "parse.pdf") {
        return text;
    }
    let reader = config::readers::resolved_name(&combo.config.parse);
    format!("{text} parse.pdf={reader}").trim_start().to_owned()
}

/// Expands `matrix` over `base`. Each combination is written as TOML and read back with the
/// settings check, so a value the check refuses becomes an [`Invalid`] with its reason.
pub fn expand(path: &Path, base: &Config, matrix: &BTreeMap<String, Vec<Value>>) -> Result<Grid> {
    let base_table = base_table(base)?;
    let mut grid = Grid {
        valid: Vec::new(),
        invalid: Vec::new(),
    };
    for settings in combinations(matrix) {
        let table = with_settings(&base_table, &settings);
        // An empty text would read back as the defaults and pass, so a failure is an error.
        let text = toml::to_string(&table).map_err(|err| Error::Eval(err.to_string()))?;
        match read::parse(path, &text) {
            Ok(file) => grid.valid.push(Combo {
                settings,
                config: file.base,
            }),
            Err(err) => grid.invalid.push(Invalid {
                settings,
                reason: err.to_string(),
            }),
        }
    }
    Ok(grid)
}

/// The base settings as a table, without the matrix itself.
fn base_table(base: &Config) -> Result<Table> {
    let mut plain = base.clone();
    plain.eval = config::Eval::default();
    let text = toml::to_string(&plain).map_err(|err| Error::Eval(err.to_string()))?;
    toml::from_str(&text).map_err(|err| Error::Eval(err.to_string()))
}

/// `base` with each setting written in its section.
fn with_settings(base: &Table, settings: &[Setting]) -> Table {
    let mut table = base.clone();
    for (key, value) in settings {
        let Some((section, name)) = key.split_once('.') else {
            continue;
        };
        let mut inner = match table.remove(section) {
            Some(Value::Table(inner)) => inner,
            _ => Table::new(),
        };
        inner.insert(name.to_owned(), value.clone());
        table.insert(section.to_owned(), Value::Table(inner));
    }
    table
}

/// Every combination, the first key varying slowest, so combinations that share the first
/// settings (the chunking, then the embedding) come one after the other.
fn combinations(matrix: &BTreeMap<String, Vec<Value>>) -> Vec<Vec<Setting>> {
    let mut combos: Vec<Vec<Setting>> = vec![Vec::new()];
    for (key, values) in matrix {
        combos = combos
            .iter()
            .flat_map(|prefix| {
                values.iter().map(move |value| {
                    let mut next = prefix.clone();
                    next.push((key.clone(), value.clone()));
                    next
                })
            })
            .collect();
    }
    combos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CONFIG_FILE;
    use std::fs;

    fn embed_values(names: &[&str]) -> BTreeMap<String, Vec<Value>> {
        let values = names
            .iter()
            .map(|name| Value::String((*name).to_owned()))
            .collect();
        BTreeMap::from([("embed.model".to_owned(), values)])
    }

    #[test]
    fn an_own_model_and_a_catalogue_model_are_both_valid_combinations() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("mine");
        fs::create_dir_all(&folder).expect("folder");
        fs::write(folder.join("model.onnx"), b"w").expect("model");
        fs::write(folder.join("tokenizer.json"), b"t").expect("tokenizer");
        let text = "[embed]\nprovider = \"onnx\"\nmodel = \"mine\"\n\n[embed.local.mine]\ndir = \"mine\"\n";
        fs::write(root.path().join(CONFIG_FILE), text).expect("config");
        let base = config::load(root.path()).expect("config loads");
        let matrix = embed_values(&["mine", "intfloat/multilingual-e5-small"]);
        let grid = expand(&root.path().join(CONFIG_FILE), &base, &matrix).expect("grid");
        assert!(grid.invalid.is_empty(), "{:?}", grid.invalid);
        assert_eq!(grid.valid.len(), 2);
        assert!(grid
            .valid
            .iter()
            .any(|combo| combo.config.embed.local.contains_key("mine")));
    }
}
