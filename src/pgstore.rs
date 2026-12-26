//! The Postgres store (`[store] type = "pgvector"`): the schema and SQL, and the reading of the
//! connection address. The index a collection keeps here is the same data as the SQLite one, in
//! tables that share a schema; several collections can live in one schema, each under its own key.
//!
//! Nothing in this module prints or stores the address or a password: errors name the
//! variable that holds the address, and the address shows only as host, port and database.

pub mod address;
mod fields;
pub mod filter_sql;
mod identity;
mod read;
pub mod sql;
pub mod store;
mod write;

pub use identity::FILE as COLLECTION_FILE;
pub use store::PgStore;
