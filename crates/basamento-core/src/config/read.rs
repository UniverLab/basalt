//! Reads `basamento.toml`: walks the table, refuses what is unknown or badly typed, and builds
//! the settings. Every refusal names the file, the key and the accepted values.

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Table, Value};

use super::{
    Chunk, Config, Embed, Eval, Parse, Retrieve, Source, Store, CONTEXTS, DEFAULT_TIMEOUT_SECONDS,
    MODES, PROVIDERS, SOURCE_TYPES, STRATEGIES, UNITS,
};
use crate::embed::remote::{self, OPENAI_URL};
use crate::error::{Error, Result};
use crate::registry;
use crate::rerank::RERANKERS;

use super::readers;
use super::remote as remote_source;
use super::store::store;

/// Sections a file may hold at the top level, besides `env`.
const SECTIONS: &[&str] = &[
    "source", "parse", "chunk", "embed", "store", "retrieve", "eval",
];

/// Keys that would hold a secret. They are refused: a secret is never written in the file, and
/// the name of the variable that holds it goes in `[embed]` as the same key with `_env` added.
const SECRET_KEYS: &[&str] = &["api_key", "password", "token", "secret", "url"];

/// The environment names a file defines, with what each one replaces.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides {
    /// Source override for this environment.
    pub source: Option<Source>,
    /// Store override for this environment.
    pub store: Option<Store>,
}

/// A checked `basamento.toml`: the base settings and every environment.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// Settings shared by every environment.
    pub base: Config,
    /// Overrides by environment name.
    pub envs: BTreeMap<String, Overrides>,
}

/// Checks the text of `basamento.toml`. `path` names the file in every refusal.
pub fn parse(path: &Path, text: &str) -> Result<File> {
    let table: Table = toml::from_str(text).map_err(|err| fail(path, err.message()))?;
    let mut top: Vec<&str> = SECTIONS.to_vec();
    top.push("env");
    check_keys(path, "the top level", &table, &top)?;
    let base = base(path, &table)?;
    let envs = environments(path, &table)?;
    Ok(File { base, envs })
}

pub(super) fn fail(path: &Path, message: impl Into<String>) -> Error {
    Error::Config {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

fn base(path: &Path, table: &Table) -> Result<Config> {
    let defaults = Config::default();
    let source = match section(path, table, "source")? {
        Some(t) => source(path, t, false)?,
        None => defaults.source,
    };
    let parse = match section(path, table, "parse")? {
        Some(t) => parse_section(path, t)?,
        None => defaults.parse,
    };
    let chunk = match section(path, table, "chunk")? {
        Some(t) => chunk(path, t)?,
        None => defaults.chunk,
    };
    let embed = match section(path, table, "embed")? {
        Some(t) => embed(path, t)?,
        None => defaults.embed,
    };
    let store = match section(path, table, "store")? {
        Some(t) => store(path, t, false)?,
        None => defaults.store,
    };
    let retrieve = match section(path, table, "retrieve")? {
        Some(t) => retrieve(path, t)?,
        None => defaults.retrieve,
    };
    let eval = match section(path, table, "eval")? {
        Some(t) => eval(path, t)?,
        None => defaults.eval,
    };
    Ok(Config {
        source,
        parse,
        chunk,
        embed,
        store,
        retrieve,
        eval,
    })
}

fn environments(path: &Path, table: &Table) -> Result<BTreeMap<String, Overrides>> {
    let mut envs = BTreeMap::new();
    let Some(value) = table.get("env") else {
        return Ok(envs);
    };
    let Value::Table(all) = value else {
        return Err(fail(path, "[env] must hold one table per environment"));
    };
    for (name, value) in all {
        if name == "local" {
            return Err(fail(
                path,
                "the environment name local is reserved for the settings outside any environment",
            ));
        }
        if !registry::valid_name(name) {
            return Err(fail(path, format!("[env.{name}] is not a valid environment name; use the rules of a collection name, such as laptop or prod-2")));
        }
        let Value::Table(env) = value else {
            return Err(fail(path, format!("[env.{name}] must be a table")));
        };
        check_keys(path, &format!("env.{name}"), env, &["source", "store"])?;
        let source = section(path, env, "source")?
            .map(|t| source(path, t, true))
            .transpose()?;
        let store = section(path, env, "store")?
            .map(|t| store(path, t, true))
            .transpose()?;
        envs.insert(name.clone(), Overrides { source, store });
    }
    Ok(envs)
}

fn section<'a>(path: &Path, table: &'a Table, name: &str) -> Result<Option<&'a Table>> {
    match table.get(name) {
        None => Ok(None),
        Some(Value::Table(t)) => Ok(Some(t)),
        Some(_) => Err(fail(path, format!("[{name}] must be a table"))),
    }
}

/// Refuses a key that is not in `allowed`, and a key that would hold a secret.
pub(super) fn check_keys(
    path: &Path,
    section: &str,
    table: &Table,
    allowed: &[&str],
) -> Result<()> {
    for key in table.keys() {
        if SECRET_KEYS.contains(&key.as_str()) && !allowed.contains(&key.as_str()) {
            return Err(fail(path, format!(
                "{key} in {section} would hold a secret; a secret is never written in the file. Name the environment variable that holds it in [embed] as {key}_env instead"
            )));
        }
        if !allowed.contains(&key.as_str()) {
            return Err(fail(
                path,
                format!(
                    "unknown key {key} in {section}; accepted keys: {}",
                    if allowed.is_empty() {
                        "none".to_owned()
                    } else {
                        allowed.join(", ")
                    }
                ),
            ));
        }
    }
    Ok(())
}

/// The keys of `[parse]` a matrix may vary.
const MATRIX_PARSE: &[&str] = &["pdf", "ocr", "timeout_seconds"];

/// `[eval]`: only `matrix`. Each key is `section.key` of `[chunk]`, `[embed]` or `[retrieve]`
/// and holds a non-empty array of values; the values themselves are checked per combination.
fn eval(path: &Path, table: &Table) -> Result<Eval> {
    check_keys(path, "[eval]", table, &["matrix"])?;
    let Some(value) = table.get("matrix") else {
        return Ok(Eval::default());
    };
    let Value::Table(axes) = value else {
        return Err(fail(path, "[eval.matrix] must be a table"));
    };
    let mut matrix = BTreeMap::new();
    for (key, value) in axes {
        let named = key.split_once('.').filter(|(section, name)| {
            (matches!(*section, "chunk" | "embed" | "retrieve") && !name.is_empty())
                || (*section == "parse" && MATRIX_PARSE.contains(name))
        });
        if named.is_none() {
            return Err(fail(path, format!(
                "[eval.matrix] key \"{key}\" must name a setting of [chunk], [embed], [retrieve] or [parse] (pdf, ocr, timeout_seconds), such as \"chunk.strategy\""
            )));
        }
        let Value::Array(values) = value else {
            return Err(fail(
                path,
                format!("[eval.matrix] \"{key}\" must be an array of values"),
            ));
        };
        if values.is_empty() {
            return Err(fail(
                path,
                format!("[eval.matrix] \"{key}\" lists no value"),
            ));
        }
        matrix.insert(key.clone(), values.clone());
    }
    Ok(Eval { matrix })
}

/// `[parse]`: `commands` (extension to argument list), `ocr` (argument list) and
/// `timeout_seconds` (1 or more).
fn parse_section(path: &Path, table: &Table) -> Result<Parse> {
    check_keys(
        path,
        "[parse]",
        table,
        &["commands", "ocr", "timeout_seconds", "pdf", "readers"],
    )?;
    let mut commands = BTreeMap::new();
    match table.get("commands") {
        None => {}
        Some(Value::Table(map)) => {
            for (ext, value) in map {
                let name = ext.trim_start_matches('.').to_lowercase();
                if name.is_empty() || name.contains(['/', '\\']) {
                    return Err(fail(
                        path,
                        format!("[parse.commands] {ext} is not an extension"),
                    ));
                }
                let what = format!("[parse.commands] {ext}");
                commands.insert(name, argv(path, &what, value)?);
            }
        }
        Some(_) => {
            return Err(wrong(
                path,
                "parse",
                "commands",
                "a table of extension = [command, arguments...]",
            ))
        }
    }
    let ocr = match table.get("ocr") {
        None => Vec::new(),
        Some(Value::Array(items)) if items.is_empty() => Vec::new(),
        Some(value) => argv(path, "[parse] ocr", value)?,
    };
    let pdf = match table.get("pdf") {
        None => None,
        // The default is the same as no `pdf`, so it is not kept: the settings compare equal.
        Some(Value::String(name)) if name == readers::DEFAULT => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => {
            return Err(wrong(
                path,
                "parse",
                "pdf",
                "the name of a PDF reader, such as \"lopdf\"",
            ))
        }
    };
    let readers = readers::parse_readers(path, table)?;
    readers::check_pdf(path, pdf.as_deref(), &readers)?;
    let timeout_seconds = match count(path, "parse", table, "timeout_seconds")? {
        None => DEFAULT_TIMEOUT_SECONDS,
        Some(0) => {
            return Err(wrong(
                path,
                "parse",
                "timeout_seconds",
                "a whole number of seconds, 1 or more",
            ))
        }
        Some(seconds) => seconds as u64,
    };
    Ok(Parse {
        commands,
        ocr,
        timeout_seconds,
        pdf,
        readers,
    })
}

/// A command as a non-empty list of non-empty strings: the program, then its arguments.
pub(super) fn argv(path: &Path, what: &str, value: &Value) -> Result<Vec<String>> {
    let Value::Array(items) = value else {
        return Err(fail(
            path,
            format!("{what} must be a list of arguments, such as [\"tool\", \"{{input}}\"]"),
        ));
    };
    let mut args = Vec::new();
    for item in items {
        match item {
            Value::String(arg) => args.push(arg.clone()),
            _ => return Err(fail(path, format!("{what} must hold only strings"))),
        }
    }
    if args.first().is_none_or(|program| program.trim().is_empty()) {
        return Err(fail(path, format!("{what} needs a program to run")));
    }
    Ok(args)
}

fn source(path: &Path, table: &Table, type_required: bool) -> Result<Source> {
    let kind = choice(
        path,
        "source",
        table,
        "type",
        SOURCE_TYPES,
        type_required,
        "local",
    )?;
    if kind == "local" {
        check_keys(
            path,
            "[source]",
            table,
            &["type", "respect_gitignore", "watch"],
        )?;
        return Ok(Source {
            kind,
            respect_gitignore: flag(path, "source", table, "respect_gitignore")?.unwrap_or(false),
            watch: flag(path, "source", table, "watch")?.unwrap_or(true),
            remote: None,
        });
    }
    let keys = remote_source::keys(&kind);
    check_keys(path, "[source]", table, &keys)?;
    if flag(path, "source", table, "watch")? == Some(true) {
        return Err(fail(
            path,
            format!(
                "[source] watch = true is not supported for type {kind}: watching is local only"
            ),
        ));
    }
    let remote = remote_source::read(path, table, &kind)?;
    Ok(Source {
        kind,
        respect_gitignore: flag(path, "source", table, "respect_gitignore")?.unwrap_or(false),
        watch: false,
        remote: Some(remote),
    })
}

fn chunk(path: &Path, table: &Table) -> Result<Chunk> {
    check_keys(
        path,
        "[chunk]",
        table,
        &[
            "max_passage_chars",
            "overlap_chars",
            "strategy",
            "unit",
            "semantic_threshold",
            "parent",
            "parent_max",
            "context",
        ],
    )?;
    let defaults = Config::default().chunk;
    let max =
        count(path, "chunk", table, "max_passage_chars")?.unwrap_or(defaults.max_passage_chars);
    let overlap = count(path, "chunk", table, "overlap_chars")?.unwrap_or(defaults.overlap_chars);
    if max == 0 || overlap >= max {
        return Err(fail(
            path,
            "[chunk] max_passage_chars must be above 0 and overlap_chars must be smaller than it",
        ));
    }
    let strategy = choice(
        path, "chunk", table, "strategy", STRATEGIES, false, "markdown",
    )?;
    let unit = choice(path, "chunk", table, "unit", UNITS, false, "chars")?;
    let semantic_threshold = match ratio(path, "chunk", table, "semantic_threshold")? {
        None => None,
        Some(_) if strategy != "semantic" => {
            return Err(fail(
                path,
                format!(
                    "[chunk] semantic_threshold is only used by strategy = \"semantic\", not {strategy}"
                ),
            ));
        }
        Some(value) => Some(value),
    };
    let (parent, parent_max) = parents(path, table, max)?;
    let context = choice(path, "chunk", table, "context", CONTEXTS, false, "none")?;
    Ok(Chunk {
        max_passage_chars: max,
        overlap_chars: overlap,
        strategy,
        unit,
        semantic_threshold,
        parent,
        parent_max,
        context,
    })
}

/// `parent` and `parent_max`: the parent_max key needs parent = true, and must be larger than
/// the passage (`max`), so that every parent holds more than one passage at its longest.
fn parents(path: &Path, table: &Table, max: usize) -> Result<(bool, Option<usize>)> {
    let parent = flag(path, "chunk", table, "parent")?.unwrap_or(false);
    let parent_max = count(path, "chunk", table, "parent_max")?;
    match parent_max {
        None => Ok((parent, None)),
        Some(_) if !parent => Err(fail(
            path,
            "[chunk] parent_max needs parent = true; without it no parents are kept",
        )),
        Some(limit) if limit <= max => Err(fail(
            path,
            format!("[chunk] parent_max ({limit}) must be larger than max_passage_chars ({max})"),
        )),
        Some(limit) => Ok((parent, Some(limit))),
    }
}

fn embed(path: &Path, table: &Table) -> Result<Embed> {
    check_keys(
        path,
        "[embed]",
        table,
        &[
            "provider",
            "model",
            "api_key_env",
            "base_url",
            "dimensions",
            "price_per_million_tokens",
            "local",
        ],
    )?;
    let defaults = Config::default().embed;
    let provider = choice(path, "embed", table, "provider", PROVIDERS, false, "onnx")?;
    let model = text(path, "embed", table, "model")?.unwrap_or(defaults.model);
    if model.trim().is_empty() {
        return Err(fail(path, "[embed] model must name an embedding model"));
    }
    let api_key_env = text(path, "embed", table, "api_key_env")?;
    if let Some(name) = &api_key_env {
        if !valid_variable_name(name) {
            return Err(fail(
                path,
                format!("[embed] api_key_env must name an environment variable, not {name}"),
            ));
        }
    }
    let base_url = text(path, "embed", table, "base_url")?;
    let dimensions = count(path, "embed", table, "dimensions")?;
    if dimensions == Some(0) {
        return Err(fail(path, "[embed] dimensions must be at least 1"));
    }
    let price_per_million_tokens = price(path, table)?;
    let local = match table.get("local") {
        Some(value) => super::local::parse_all(path, value)?,
        None => BTreeMap::new(),
    };
    let embed = Embed {
        provider,
        model,
        local,
        api_key_env,
        base_url,
        dimensions,
        price_per_million_tokens,
    };
    check_provider(path, &embed)?;
    Ok(embed)
}

/// `price_per_million_tokens`: a number, 0 or more.
fn price(path: &Path, table: &Table) -> Result<Option<f64>> {
    match table.get("price_per_million_tokens") {
        None => Ok(None),
        Some(Value::Float(f)) if *f >= 0.0 && f.is_finite() => Ok(Some(*f)),
        Some(Value::Integer(n)) if *n >= 0 => Ok(Some(*n as f64)),
        Some(_) => Err(wrong(
            path,
            "embed",
            "price_per_million_tokens",
            "a price, 0 or more",
        )),
    }
}

/// The keys that only some providers take, and the address rules of the remote ones.
fn check_provider(path: &Path, embed: &Embed) -> Result<()> {
    if embed.provider == "onnx" {
        if embed.base_url.is_some() {
            return Err(fail(
                path,
                "[embed] base_url applies to openai and ollama only",
            ));
        }
        if embed.dimensions.is_some() {
            return Err(fail(path, "[embed] dimensions applies to openai only"));
        }
        return Ok(());
    }
    if embed.provider != "onnx" && !embed.local.is_empty() {
        return Err(fail(path, "[embed.local] applies to provider onnx only"));
    }
    if embed.provider == "ollama" && embed.dimensions.is_some() {
        return Err(fail(path, "[embed] dimensions applies to openai only"));
    }
    let is_default_openai = embed.provider == "openai"
        && embed
            .base_url
            .as_deref()
            .is_none_or(|url| url.trim_end_matches('/') == OPENAI_URL);
    if is_default_openai && embed.api_key_env.is_none() {
        return Err(fail(
            path,
            "[embed] api_key_env is required for the default OpenAI address; name the variable that holds the key",
        ));
    }
    if let Some(url) = &embed.base_url {
        remote::check_address(url)
            .map_err(|message| fail(path, format!("[embed] base_url: {message}")))?;
    }
    Ok(())
}

/// A variable name: letters, digits and `_`, not starting with a digit.
pub(super) fn valid_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn retrieve(path: &Path, table: &Table) -> Result<Retrieve> {
    check_keys(
        path,
        "[retrieve]",
        table,
        &["mode", "alpha", "top_k", "rerank", "rerank_candidates"],
    )?;
    let defaults = Config::default().retrieve;
    let mode = choice(
        path,
        "retrieve",
        table,
        "mode",
        MODES,
        false,
        &defaults.mode,
    )?;
    let alpha = ratio(path, "retrieve", table, "alpha")?.unwrap_or(defaults.alpha);
    let top_k = count(path, "retrieve", table, "top_k")?.unwrap_or(defaults.top_k);
    if top_k == 0 {
        return Err(fail(path, "[retrieve] top_k must be 1 or more"));
    }
    let rerank = choice(
        path,
        "retrieve",
        table,
        "rerank",
        RERANKERS,
        false,
        &defaults.rerank,
    )?;
    let rerank_candidates =
        count(path, "retrieve", table, "rerank_candidates")?.unwrap_or(defaults.rerank_candidates);
    if !(5..=200).contains(&rerank_candidates) {
        return Err(fail(
            path,
            "[retrieve] rerank_candidates must be from 5 to 200",
        ));
    }
    Ok(Retrieve {
        mode,
        alpha,
        top_k,
        rerank,
        rerank_candidates,
    })
}

pub(super) fn wrong(path: &Path, section: &str, key: &str, what: &str) -> Error {
    fail(path, format!("[{section}] {key} must be {what}"))
}

pub(super) fn text(path: &Path, section: &str, table: &Table, key: &str) -> Result<Option<String>> {
    match table.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(wrong(path, section, key, "a string")),
    }
}

/// A string from a fixed list. `required` refuses a missing key; `fallback` is used otherwise.
pub(super) fn choice(
    path: &Path,
    section: &str,
    table: &Table,
    key: &str,
    allowed: &[&str],
    required: bool,
    fallback: &str,
) -> Result<String> {
    let value = match text(path, section, table, key)? {
        Some(value) => value,
        None if required => {
            return Err(fail(
                path,
                format!(
                    "[{section}] {key} is required; accepted values: {}",
                    allowed.join(", ")
                ),
            ));
        }
        None => fallback.to_owned(),
    };
    if allowed.contains(&value.as_str()) {
        Ok(value)
    } else {
        Err(fail(
            path,
            format!(
                "[{section}] {key} = \"{value}\" is not accepted; accepted values: {}",
                allowed.join(", ")
            ),
        ))
    }
}

fn flag(path: &Path, section: &str, table: &Table, key: &str) -> Result<Option<bool>> {
    match table.get(key) {
        None => Ok(None),
        Some(Value::Boolean(b)) => Ok(Some(*b)),
        Some(_) => Err(wrong(path, section, key, "true or false")),
    }
}

pub(super) fn count(path: &Path, section: &str, table: &Table, key: &str) -> Result<Option<usize>> {
    match table.get(key) {
        None => Ok(None),
        Some(Value::Integer(n)) => usize::try_from(*n)
            .map(Some)
            .map_err(|_| wrong(path, section, key, "a whole number, 0 or more")),
        Some(_) => Err(wrong(path, section, key, "a whole number, 0 or more")),
    }
}

fn ratio(path: &Path, section: &str, table: &Table, key: &str) -> Result<Option<f64>> {
    let value = match table.get(key) {
        None => return Ok(None),
        Some(Value::Float(f)) => *f,
        Some(Value::Integer(n)) => *n as f64,
        Some(_) => return Err(wrong(path, section, key, "a number from 0 to 1")),
    };
    if (0.0..=1.0).contains(&value) {
        Ok(Some(value))
    } else {
        Err(wrong(path, section, key, "a number from 0 to 1"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> String {
        match parse(Path::new("basamento.toml"), text) {
            Err(Error::Config { message, .. }) => message,
            other => panic!("expected a config error, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_file_is_the_defaults() {
        let file = parse(Path::new("basamento.toml"), "").expect("valid");
        assert_eq!(file.base, Config::default());
        assert!(file.envs.is_empty());
    }

    #[test]
    fn an_unknown_key_names_the_section_and_the_accepted_keys() {
        let message = refused("[chunk]\ncolour = 1\n");
        assert!(message.contains("colour"), "{message}");
        assert!(message.contains("[chunk]"), "{message}");
        assert!(message.contains("max_passage_chars"), "{message}");
    }

    #[test]
    fn a_flat_key_from_before_the_sections_is_refused() {
        assert!(refused("max_passage_chars = 100\n").contains("max_passage_chars"));
    }

    #[test]
    fn an_api_key_variable_name_is_read_in_embed_and_checked() {
        let file = parse(
            Path::new("basamento.toml"),
            "[embed]\napi_key_env = \"LAB_KEY\"\n",
        )
        .expect("accepted");
        assert_eq!(file.base.embed.api_key_env.as_deref(), Some("LAB_KEY"));
        let message = refused("[embed]\napi_key_env = \"1 bad\"\n");
        assert!(
            message.contains("api_key_env must name an environment variable"),
            "{message}"
        );
    }

    #[test]
    fn a_secret_key_is_refused_with_the_env_form() {
        let message = refused("[embed]\napi_key = \"abc\"\n");
        assert!(message.contains("never written"), "{message}");
        assert!(message.contains("api_key_env"), "{message}");
    }

    #[test]
    fn a_wrong_value_names_the_accepted_values() {
        let message = refused("[retrieve]\nmode = \"both\"\n");
        assert!(message.contains("words, meaning, hybrid"), "{message}");
        assert!(refused("[retrieve]\nalpha = 1.5\n").contains("0 to 1"));
    }

    #[test]
    fn the_second_pass_reads_from_5_to_200_candidates_and_only_known_models() {
        assert!(refused("[retrieve]\nrerank_candidates = 4\n").contains("5 to 200"));
        assert!(refused("[retrieve]\nrerank_candidates = 201\n").contains("5 to 200"));
        assert!(refused("[retrieve]\nrerank = \"other\"\n").contains("none"));
        let config = parse(
            Path::new("basamento.toml"),
            "[retrieve]\nrerank = \"none\"\nrerank_candidates = 200\n",
        )
        .unwrap();
        assert_eq!(config.base.retrieve.rerank, "none");
        assert_eq!(config.base.retrieve.rerank_candidates, 200);
    }

    #[test]
    fn an_environment_replaces_a_whole_section_and_needs_its_type() {
        let text = "[env.prod.store]\n";
        assert!(refused(text).contains("type is required"));
        let text = "[env.prod.source]\ntype = \"local\"\n";
        let file = parse(Path::new("basamento.toml"), text).expect("valid");
        assert!(file.envs["prod"].source.is_some());
    }

    #[test]
    fn only_source_and_store_are_accepted_inside_an_environment() {
        assert!(refused("[env.prod.chunk]\n").contains("unknown key chunk"));
    }

    #[test]
    fn local_is_reserved_and_names_must_be_valid() {
        assert!(refused("[env.local.source]\ntype = \"local\"\n").contains("reserved"));
        assert!(refused("[env.Bad.source]\ntype = \"local\"\n").contains("not a valid"));
    }
}
