//! Errors a person can meet, each with a stable code and a next step.

use std::fmt;
use std::path::PathBuf;

/// Everything that can go wrong in Basamento. `code` is part of the `--json` contract.
#[derive(Debug)]
pub enum Error {
    /// No `basamento.toml` in the folder or any parent of it.
    NoCollection {
        /// The start.
        start: PathBuf,
    },
    /// The query has no words to search for.
    EmptyQuery,
    /// A file or folder could not be read or written.
    Io {
        /// The file or folder.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// `basamento.toml` is present but not valid.
    Config {
        /// The file or folder.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
    /// The index could not be opened, built or searched.
    Db(String),
    /// The Postgres store cannot be used. The message is ready to show: when a privilege or
    /// the `vector` or `unaccent` extension is missing, it holds the SQL an administrator runs.
    /// It never holds the connection address or a password.
    Store {
        /// What went wrong.
        message: String,
    },
    /// The local model or ONNX Runtime is missing, damaged or cannot run.
    Model(String),
    /// A model file could not be downloaded. The message names the file and the address.
    Network {
        /// What went wrong.
        message: String,
    },
    /// A state the code cannot reach: a bug in Basamento. The message says what failed.
    Internal(String),
    /// Another sync (or a watcher update) is running in this collection, and this one did not wait for it.
    Busy,
    /// The index was made by a newer Basamento. It is left untouched; this build cannot read it.
    NewerIndex {
        /// The file or folder.
        path: PathBuf,
    },
    /// The index was built with another model than `basamento.toml` names.
    ModelMismatch {
        /// The model the index was built with, if recorded.
        stored: Option<String>,
        /// The model the config names.
        configured: String,
    },
    /// The name is already registered for another folder; `suggestion` is free.
    NameTaken {
        /// The collection name.
        name: String,
        /// The folder.
        folder: PathBuf,
        /// A free name to use instead.
        suggestion: String,
    },
    /// No registered collection has this name; `known` lists the registered ones.
    UnknownCollection {
        /// The collection name.
        name: String,
        /// The registered collection names.
        known: Vec<String>,
    },
    /// The current folder is in no collection; `known` lists the registered ones.
    NoCollectionHere {
        /// The start.
        start: PathBuf,
        /// The registered collection names.
        known: Vec<String>,
    },
    /// A collection name must be 1 to 64 lowercase letters, digits, `-` or `_`, starting
    /// with a letter or digit.
    BadName {
        /// The collection name.
        name: String,
    },
    /// The registry file (the list of collections) could not be read or is not valid.
    Registry {
        /// The file or folder.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
    /// A result limit outside the allowed range; `limit` is what was asked.
    BadLimit {
        /// The limit.
        limit: usize,
        /// The max.
        max: usize,
    },
    /// `eval` could not run or a threshold was not met; the message says why.
    Eval(String),
    /// A `--where` condition that cannot be read: the column of the wrong part and what is wrong.
    BadFilter {
        /// The column.
        column: usize,
        /// What went wrong.
        message: String,
    },
}

/// Result type used across the library.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Stable machine-readable code, printed under `--json`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoCollection { .. } => "no_collection",
            Self::EmptyQuery => "empty_query",
            Self::Io { .. } => "io",
            Self::Config { .. } => "config",
            Self::Db(_) | Self::NewerIndex { .. } => "db",
            Self::Store { .. } => "store",
            Self::Model(_) => "model",
            Self::Network { .. } => "network",
            Self::ModelMismatch { .. } => "model_mismatch",
            Self::Internal(_) => "internal",
            Self::Busy => "busy",
            Self::NameTaken { .. } => "name_taken",
            Self::UnknownCollection { .. } => "unknown_collection",
            Self::NoCollectionHere { .. } => "no_collection",
            Self::BadName { .. } => "bad_name",
            Self::Registry { .. } => "registry",
            Self::BadLimit { .. } => "bad_limit",
            Self::Eval(_) => "eval",
            Self::BadFilter { .. } => "bad_filter",
        }
    }
}

/// Names of the registered collections, for a message: `a, b, c`, or a note when there are none.
fn list_names(known: &[String]) -> String {
    if known.is_empty() {
        "No collection is registered yet. Run `basamento init` in a folder first.".to_owned()
    } else {
        format!("Registered collections: {}.", known.join(", "))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameTaken {
                name,
                folder,
                suggestion,
            } => write!(
                f,
                "The name {name} is already used by {}. Choose another with `--name`, for example `--name {suggestion}`.",
                folder.display()
            ),
            Self::UnknownCollection { name, known } => write!(
                f,
                "There is no collection called {name}. {} See them with `basamento collections`.",
                list_names(known)
            ),
            Self::NoCollectionHere { start, known } => write!(
                f,
                "{} is not in any collection. Run `basamento init` in it first, or name a collection with `--in` or `--all`. {}",
                start.display(),
                list_names(known)
            ),
            Self::BadName { name } => write!(
                f,
                "{name} is not a valid collection name. Use 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit."
            ),
            Self::BadLimit { limit, max } => {
                write!(f, "The limit must be from 1 to {max}, not {limit}.")
            }
            Self::Registry { path, message } => write!(
                f,
                "The list of collections in {} is not usable: {message}. Fix or delete that file.",
                path.display()
            ),
            Self::NoCollection { start } => write!(
                f,
                "No basamento.toml was found in {} or in any parent folder. Run `basamento init` in the folder you want to search first.",
                start.display()
            ),
            Self::EmptyQuery => write!(
                f,
                "The query has no words to search for. Give at least one word, for example: basamento query \"calibration\"."
            ),
            Self::Io { path, source } => write!(
                f,
                "Could not use {}: {source}. Check that the path exists and that you have permission to use it.",
                path.display()
            ),
            Self::Config { path, message } => write!(
                f,
                "The settings in {} are not valid: {message}. Fix that line, or delete the file and run `basamento init` again.",
                path.display()
            ),
            Self::Db(message) => write!(
                f,
                "The index could not be used: {message}. Run `basamento sync` to build or rebuild it."
            ),
            Self::Store { message } => write!(f, "{message}"),
            Self::Model(message) | Self::Network { message } | Self::Eval(message) => {
                write!(f, "{message}")
            }
            Self::BadFilter { column, message } => write!(
                f,
                "The condition at column {column} of --where is not valid: {message}. Example: {}",
                crate::filter::EXAMPLE
            ),
            Self::Internal(message) => write!(
                f,
                "Basamento hit an internal error: {message}. Please report it with the command you ran."
            ),
            Self::NewerIndex { path } => write!(
                f,
                "The index at {} was made by a newer version of basamento. Update basamento; it was left untouched.",
                path.display()
            ),
            Self::Busy => write!(
                f,
                "Another sync is running in this collection, and the watcher may be updating it. Wait for it to finish, then run the command again."
            ),
            Self::ModelMismatch { stored, configured } => write!(
                f,
                "The index was built with {}, but basamento.toml names {configured}. Run `basamento sync` to embed the passages again with it, or query with `--mode words`.",
                stored.as_deref().map_or("no recorded model".to_owned(), |m| format!("the model {m}"))
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
