//! The Qdrant store (`[store] type = "qdrant"`): the [`Store`] contract over Qdrant's HTTP API.
//! One Qdrant collection holds one or more basamento collections, each under its key in the
//! `collection` payload. Every point of a file's passages carries a generation; a file marker
//! names the current one, and searches keep only passages of the current generation. The
//! reasoning is in [`write`] and [`read`].
//!
//! Nothing here names the API key, the whole address with a key, or a secret: errors carry the
//! server's own words only.

#[cfg(feature = "store-qdrant")]
pub mod http;
#[cfg(feature = "store-qdrant")]
mod ids;
#[cfg(feature = "store-qdrant")]
mod matcher;
#[cfg(feature = "store-qdrant")]
mod payload;
#[cfg(feature = "store-qdrant")]
mod read;
pub mod url;
#[cfg(feature = "store-qdrant")]
mod write;

#[cfg(feature = "store-qdrant")]
mod store;
#[cfg(feature = "store-qdrant")]
pub use http::{Transport, Verb};
#[cfg(feature = "store-qdrant")]
pub use store::QdrantStore;
