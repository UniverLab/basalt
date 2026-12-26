//! Basamento: turn a folder of notes into a searchable collection.
//!
//! All behaviour lives here and knows nothing about terminals: nothing in this crate prints,
//! and messages reach the caller through return values or callbacks. The `basamento`
//! binary only parses arguments and prints.

#![deny(missing_docs)]
#![deny(clippy::print_stdout, clippy::print_stderr)]
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

pub mod cache;
pub mod cache_report;
pub mod canopy;
pub mod chunk;
pub mod collections;
pub mod commands;
pub mod commands_consent;
pub mod compare;
pub mod config;
pub mod consent;
pub mod contract;
pub mod embed;
pub mod error;
pub mod eval;
pub mod filter;
pub mod freshness;
pub mod frontmatter;
pub mod fuse;
pub mod import;
pub mod index;
pub mod init;
pub mod isolate;
pub mod lock;
pub mod matrix;
pub mod migrate;
pub mod multi;
pub mod parse;
pub mod pdf;
#[cfg(feature = "store-pgvector")]
pub mod pgstore;
pub mod pipeline;
pub mod plan;
pub mod preview;
pub mod prompt;
pub mod qdrant;
pub mod query;
pub mod registry;
pub mod remote;
pub mod rerank;
pub mod retrieve;
pub mod scan;
pub mod service;
#[allow(unsafe_code)]
pub mod sqlite_ext;
pub mod status;
pub mod summary;
pub mod sync;
pub mod vectors;
pub mod watch;

pub use config::{collection_root, find_root, Config};
pub use error::{Error, Result};
pub use freshness::{refresh, Freshness};
pub use init::{init, InitOutcome};
pub use multi::{problem_error_json, to_json, Answer, CollectionHit, Problem};
pub use query::{error_json, query, Hit, Mode};
pub use sync::{sync, sync_with, sync_with_runner, SyncReport};

/// Something a long step reports while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// A model file is about to be downloaded.
    Download {
        /// The collection name.
        name: &'static str,
        /// Where the file is downloaded from.
        url: &'static str,
        /// Size in bytes.
        bytes: u64,
    },
    /// Passages embedded so far, out of the total, with an estimate of the time left.
    Embed {
        /// Passages done so far.
        done: usize,
        /// Passages in total.
        total: usize,
        /// Estimated seconds left, if known.
        eta_secs: Option<u64>,
    },
    /// A line for the person, such as where a sync sends the text and what it costs.
    Notice {
        /// The text.
        text: String,
    },
}
