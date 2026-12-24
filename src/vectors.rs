//! Vectors and the model record, in the same `.basalt/index.db` as the passages.
//!
//! Vectors use the `vec0` table of the `sqlite-vec` extension, compiled into the
//! binary. Each vector shares the rowid of its passage in the `passages` table.

use rusqlite::{params, Connection, OptionalExtension};

use crate::embed::DIMENSIONS;
use crate::error::Result;

/// Key in the `meta` table that holds the model which made the vectors.
pub const MODEL_KEY: &str = "embedding_model";

/// Creates the vector table and the metadata table if they are missing.
pub fn create_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE VIRTUAL TABLE IF NOT EXISTS passage_vectors USING vec0(embedding float[{DIMENSIONS}]);"
    ))?;
    Ok(())
}

/// The vector as the little-endian bytes `vec0` expects.
#[must_use]
pub fn encode(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Key in the `meta` table that holds the passage settings the index was split with.
pub const CHUNKING_KEY: &str = "chunking";

/// Writes the model name, replacing any earlier one.
pub fn set_model(conn: &Connection, model: &str) -> Result<()> {
    set_meta(conn, MODEL_KEY, model)
}

/// The model that made the vectors in this index, if one was recorded.
pub fn stored_model(conn: &Connection) -> Result<Option<String>> {
    stored_meta(conn, MODEL_KEY)
}

/// Writes one value of the `meta` table, replacing any earlier one.
pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// One value of the `meta` table, if it was recorded.
pub fn stored_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    let value = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_writes_four_bytes_per_value() {
        let bytes = encode(&[1.0, -2.5]);
        assert_eq!(bytes.len(), 8);
        assert_eq!(&bytes[..4], &1.0_f32.to_le_bytes());
    }
}
