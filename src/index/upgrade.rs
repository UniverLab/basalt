//! Opening an index of any layout: reads the layout it has and upgrades an older one, one
//! step at a time, each step in its own transaction.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use super::{NOT_UPGRADED, SCHEMA_VERSION};
use crate::error::{Error, Result};
use crate::migrate::{self, Layout};

/// Reads the layout of the index behind `conn`. Reads only; nothing is written.
pub(super) fn read_layout(conn: &Connection) -> Result<Layout> {
    let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
    let has_meta: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
        [],
        |row| row.get(0),
    )?;
    let recorded: Option<String> = if has_meta == 0 {
        None
    } else {
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()?
    };
    Ok(migrate::classify(
        tables == 0,
        has_meta != 0,
        recorded.as_deref(),
    ))
}

/// The layout of the index file at `path`, read without changing it.
pub(super) fn file_layout(path: &Path) -> Result<Layout> {
    let conn = Connection::open(path)?;
    read_layout(&conn)
}

/// Brings an index opened on `conn` to the current layout. A newer layout is refused; an
/// older one is upgraded, and an upgrade that fails is reported as such.
pub(super) fn bring_up_to_date(conn: &mut Connection, path: &Path) -> Result<()> {
    match read_layout(conn)? {
        Layout::Current => Ok(()),
        Layout::Newer(_) => Err(Error::NewerIndex {
            path: path.to_path_buf(),
        }),
        Layout::Older(from) => {
            upgrade(conn, from.unwrap_or(0)).map_err(|_| Error::Db(NOT_UPGRADED.to_owned()))
        }
    }
}

/// Upgrades an index from layout `from` to the current one, one step at a time. Each step
/// and the version change it makes are one transaction, so an interrupted upgrade keeps the
/// layout it had. Fails when a step does not exist.
fn upgrade(conn: &mut Connection, from: u32) -> Result<()> {
    let mut version = from;
    while version < SCHEMA_VERSION {
        let sql = migrate::step_sql(version)
            .ok_or_else(|| Error::Db(format!("there is no upgrade from format {version}")))?;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            params![(version + 1).to_string()],
        )?;
        tx.commit()?;
        version += 1;
    }
    Ok(())
}
