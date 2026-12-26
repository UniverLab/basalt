//! Vectors and the model record, in the same `.basamento/index.db` as the passages.
//!
//! Vectors use the `vec0` table of the `sqlite-vec` extension, compiled into the
//! binary. Each vector shares the rowid of its passage in the `passages` table.

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

/// Metadata keys are part of the contract: the store keeps them, the stages name them.
pub use crate::contract::{CHUNKING_KEY, DIMENSIONS_KEY, MODEL_KEY};

/// Creates the vector table for `dims` values and the metadata table if they are missing.
/// The size is recorded the first time; an existing table keeps its size.
pub fn create_tables(conn: &Connection, dims: usize) -> Result<()> {
    create_meta(conn)?;
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS passage_vectors USING vec0(embedding float[{dims}]);"
    ))?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
        params![DIMENSIONS_KEY, dims.to_string()],
    )?;
    Ok(())
}

/// Creates the metadata table if it is missing.
pub fn create_meta(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    Ok(())
}

/// The vector size the index was built for, if it was recorded.
pub fn stored_dimensions(conn: &Connection) -> Result<Option<usize>> {
    Ok(stored_meta(conn, DIMENSIONS_KEY)?.and_then(|text| text.parse().ok()))
}

/// Replaces the vector table with one of `dims` values, and forgets the model so that the
/// next sync embeds every passage again. Used when the model's vector size differs.
pub fn replace_vector_table(conn: &Connection, dims: usize) -> Result<()> {
    conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS passage_vectors;
         CREATE VIRTUAL TABLE passage_vectors USING vec0(embedding float[{dims}]);"
    ))?;
    set_meta(conn, DIMENSIONS_KEY, &dims.to_string())?;
    conn.execute("DELETE FROM meta WHERE key = ?1", params![MODEL_KEY])?;
    Ok(())
}

/// The vector as the little-endian bytes `vec0` expects.
#[must_use]
pub fn encode(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// The vector that [`encode`] wrote, or `None` when the bytes are not `dimensions` values.
#[must_use]
pub fn decode(bytes: &[u8], dimensions: usize) -> Option<Vec<f32>> {
    if bytes.len() != dimensions.checked_mul(4)? {
        return None;
    }
    bytes
        .chunks(4)
        .map(|four| <[u8; 4]>::try_from(four).ok().map(f32::from_le_bytes))
        .collect()
}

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
        assert_eq!(bytes.get(..4), Some(&1.0_f32.to_le_bytes()[..]));
    }

    #[test]
    fn decoding_gives_back_the_vector_or_nothing() {
        let bytes = encode(&[1.0, -2.5]);
        assert_eq!(decode(&bytes, 2), Some(vec![1.0, -2.5]));
        assert_eq!(decode(&bytes, 3), None, "wrong size");
        assert_eq!(decode(&bytes[..7], 2), None, "truncated");
    }
}
