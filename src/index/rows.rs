//! Small conversions of the index: counts for SQLite, and reading integers back from rows.

use crate::error::{Error, Result};

/// A count as the signed integer SQLite stores; a value that does not fit is an error.
pub(super) fn to_i64(n: usize) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Db(format!("the number {n} is too large for the index")))
}

/// A stored line number read back as `usize`; a negative value is a damaged index.
pub(super) fn row_usize(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<usize> {
    let value: i64 = row.get(column)?;
    usize::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

/// A page number that may be absent (NULL) for Markdown and text passages.
pub(super) fn row_opt_usize(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<usize>> {
    let value: Option<i64> = row.get(column)?;
    value
        .map(|value| {
            usize::try_from(value)
                .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
        })
        .transpose()
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err.to_string())
    }
}
