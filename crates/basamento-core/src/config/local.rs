//! `[embed.local.<name>]`: an embedding model the user keeps in a folder of their own.
//!
//! The folder holds `model.onnx` and `tokenizer.json` (plus any external data the model
//! names, which ONNX Runtime finds beside it). `model = "<name>"` under `[embed]` selects it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use toml::{Table, Value};

use super::read::{check_keys, count, fail, text};
use crate::embed::catalogue::{self, Pooling};
use crate::embed::DEFAULT_MAX_TOKENS;
use crate::error::Result;

/// One own model, as the file describes it. `dir` is absolute: a relative one is taken from
/// the folder of `basamento.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Local {
    /// Folder that holds `model.onnx` and `tokenizer.json`.
    pub dir: PathBuf,
    /// `mean` or `cls`: how token vectors become one vector.
    pub pooling: String,
    /// Text put before each query; empty for none.
    pub query_prefix: String,
    /// Text put before each passage; empty for none.
    pub passage_prefix: String,
    /// Longest input the model takes, in tokens.
    pub max_tokens: usize,
}

/// Reads every `[embed.local.<name>]` table. `value` is the `local` key of `[embed]`.
pub fn parse_all(path: &Path, value: &Value) -> Result<BTreeMap<String, Local>> {
    let Value::Table(models) = value else {
        return Err(fail(
            path,
            "[embed.local] must hold one table per model, such as [embed.local.mine]",
        ));
    };
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    models
        .iter()
        .map(|(name, value)| {
            let Value::Table(table) = value else {
                return Err(fail(
                    path,
                    format!("[embed.local.{name}] must be a table of settings"),
                ));
            };
            Ok((name.clone(), one(path, name, table, folder)?))
        })
        .collect()
}

/// Reads the settings of one own model called `name`.
fn one(path: &Path, name: &str, table: &Table, folder: &Path) -> Result<Local> {
    let section = format!("embed.local.{name}");
    if catalogue::find(name).is_some() {
        return Err(fail(
            path,
            format!(
                "[embed.local.{name}] takes the name of a catalogue model; choose another name"
            ),
        ));
    }
    if !valid_name(name) {
        return Err(fail(
            path,
            format!("[embed.local.{name}] the name may hold only letters, digits, - and _"),
        ));
    }
    check_keys(
        path,
        &format!("[{section}]"),
        table,
        &[
            "dir",
            "pooling",
            "query_prefix",
            "passage_prefix",
            "max_tokens",
        ],
    )?;
    let Some(dir) = text(path, &section, table, "dir")? else {
        return Err(fail(
            path,
            format!(
                "[{section}] dir is required: the folder that holds model.onnx and tokenizer.json"
            ),
        ));
    };
    let pooling = text(path, &section, table, "pooling")?.unwrap_or_else(|| "mean".to_owned());
    if Pooling::parse(&pooling).is_none() {
        return Err(fail(
            path,
            format!("[{section}] pooling must be mean or cls, not {pooling}"),
        ));
    }
    let max_tokens = count(path, &section, table, "max_tokens")?.unwrap_or(DEFAULT_MAX_TOKENS);
    if max_tokens == 0 {
        return Err(fail(
            path,
            format!("[{section}] max_tokens must be at least 1"),
        ));
    }
    Ok(Local {
        dir: folder.join(dir),
        pooling,
        query_prefix: text(path, &section, table, "query_prefix")?.unwrap_or_default(),
        passage_prefix: text(path, &section, table, "passage_prefix")?.unwrap_or_default(),
        max_tokens,
    })
}

/// Letters, digits, `-` and `_`: a name that is also a plain TOML key.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<BTreeMap<String, Local>> {
        let table: Table = text.parse().expect("valid TOML in the test");
        match table.get("local") {
            Some(value) => parse_all(Path::new("/work/basamento.toml"), value),
            None => Ok(BTreeMap::new()),
        }
    }

    #[test]
    fn an_own_model_takes_its_defaults_and_a_relative_folder_from_the_file() {
        let models = parse("[local.mine]\ndir = \"models/mine\"\n").expect("valid");
        let mine = &models["mine"];
        assert_eq!(mine.dir, Path::new("/work/models/mine"));
        assert_eq!(mine.pooling, "mean");
        assert_eq!(mine.query_prefix, "");
        assert_eq!(mine.passage_prefix, "");
        assert_eq!(mine.max_tokens, 512);
    }

    #[test]
    fn an_absolute_folder_stays_as_it_is() {
        let models =
            parse("[local.mine]\ndir = \"/data/m\"\npooling = \"cls\"\nmax_tokens = 256\n")
                .expect("valid");
        assert_eq!(models["mine"].dir, Path::new("/data/m"));
        assert_eq!(models["mine"].pooling, "cls");
        assert_eq!(models["mine"].max_tokens, 256);
    }

    #[test]
    fn a_catalogue_id_cannot_be_redefined() {
        let message = parse("[local.\"intfloat/multilingual-e5-base\"]\ndir = \"/m\"\n")
            .expect_err("refused")
            .to_string();
        assert!(message.contains("catalogue model"), "{message}");
    }

    #[test]
    fn a_missing_dir_or_a_bad_pooling_or_limit_is_refused() {
        assert!(parse("[local.mine]\npooling = \"mean\"\n").is_err());
        let pooling =
            parse("[local.mine]\ndir = \"/m\"\npooling = \"max\"\n").expect_err("refused");
        assert!(pooling.to_string().contains("mean or cls"));
        assert!(parse("[local.mine]\ndir = \"/m\"\nmax_tokens = 0\n").is_err());
        assert!(parse("[local.mine]\ndir = \"/m\"\nlimit = 3\n").is_err());
    }

    #[test]
    fn a_name_with_a_dot_or_a_space_is_refused() {
        assert!(parse("[local.\"a.b\"]\ndir = \"/m\"\n").is_err());
    }
}
