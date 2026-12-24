//! Vectors and the model record, in the same `.basalt/index.db` as the passages.
//!
//! Vectors use the `vec0` table of the `sqlite-vec` extension, compiled into the
//! binary. Each vector shares the rowid of its passage in the `passages` table.

use std::sync::Once;

use rusqlite::{params, Connection, OptionalExtension};

use crate::embed::DIMENSIONS;
use crate::error::Result;

/// Key in the `meta` table that holds the model which made the vectors.
pub const MODEL_KEY: &str = "embedding_model";

/// Makes every connection opened from now on load `sqlite-vec`. Safe to call repeatedly.
pub fn register_extension() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the extension's documented entry point with the
        // signature SQLite expects for an auto-extension; the function pointer is only
        // transmuted to the callback type that `sqlite3_auto_extension` takes.
        type EntryPoint = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;
        unsafe {
            let entry: EntryPoint = std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
            rusqlite::ffi::sqlite3_auto_extension(Some(entry));
        }
    });
}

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

/// Writes the model name, replacing any earlier one.
pub fn set_model(conn: &Connection, model: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![MODEL_KEY, model],
    )?;
    Ok(())
}

/// The model that made the vectors in this index, if one was recorded.
pub fn stored_model(conn: &Connection) -> Result<Option<String>> {
    let model = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![MODEL_KEY],
            |row| row.get(0),
        )
        .optional()?;
    Ok(model)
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
