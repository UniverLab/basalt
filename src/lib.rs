//! Basalt: turn a folder of notes into a searchable collection.
//!
//! All behaviour lives here and knows nothing about terminals. The `basalt-rag`
//! binary only parses arguments and prints.

pub mod chunk;
pub mod config;
pub mod error;
pub mod index;
pub mod init;
pub mod query;
pub mod sync;

pub use config::{collection_root, find_root, Config};
pub use error::{Error, Result};
pub use init::{init, InitOutcome};
pub use query::{error_json, query, to_json, Hit};
pub use sync::{sync, SyncReport};
