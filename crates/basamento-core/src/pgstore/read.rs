//! The reads of the Postgres store: the two searches, the passages and parents they return, and
//! the records and counts of a collection.
//!
//! Words are matched with full-text search in the `simple` configuration over text without
//! accents. Meaning uses the distance of the index: `<->` (L2, as SQLite) for `exact`, and
//! cosine `<=>` for `hnsw`, which is the operator its index is built for.

use std::collections::HashSet;

use postgres::types::ToSql;
use postgres::{Client, Row};

use super::filter_sql::{self, Clause};
use super::sql::HNSW;
use super::store::{db_error, PgStore};
use super::write::{table, vector_text};
use crate::chunk::Passage;
use crate::contract::{Counts, Entry, FileRecord, Found, WordRule, MODEL_KEY};
use crate::error::{Error, Result};
use crate::filter::Filter;

/// The `ef_search` of an HNSW search: at least 100, and at least the number asked for.
#[must_use]
pub fn ef_search(limit: usize) -> usize {
    limit.max(100)
}

/// The query of each word rule. `plainto_tsquery` never reads its text as query syntax; the
/// any-word form only swaps its `&` for `|`, so every word is an alternative.
fn word_query(rule: WordRule) -> &'static str {
    match rule {
        WordRule::EveryWord => "plainto_tsquery('simple', public.unaccent($2))",
        WordRule::AnyWord => {
            "replace(plainto_tsquery('simple', public.unaccent($2))::text, ' & ', ' | ')::tsquery"
        }
    }
}

/// Passages whose words match `text` under `rule`, best first. `EveryWord` needs all the words
/// to match, accents aside; `AnyWord` needs at least one.
pub fn search_words(
    client: &mut Client,
    store: &PgStore,
    text: &str,
    rule: WordRule,
    filter: &Filter,
    limit: usize,
) -> Result<Vec<i64>> {
    if text.split_whitespace().next().is_none() {
        return Ok(Vec::new());
    }
    let mut clause = clause_for(client, store, filter, 3)?;
    let query = word_query(rule);
    let sql = format!(
        "SELECT p.id FROM {passages} p
         WHERE p.collection = $1 AND p.tsv @@ {query}{cond}
         ORDER BY ts_rank(p.tsv, {query}) DESC, p.id
         LIMIT ${n}",
        passages = table(store.schema(), "passages"),
        cond = clause.and_sql(),
        n = 3 + clause.params.len(),
    );
    let mut params: Vec<Box<dyn ToSql + Sync>> = vec![
        Box::new(store.collection().to_owned()),
        Box::new(text.to_owned()),
    ];
    params.append(&mut clause.params);
    params.push(Box::new(limit_i64(limit)?));
    ids_of(client, &sql, &params)
}

/// Passages whose vectors are nearest to `vector`, nearest first.
pub fn search_vector(
    client: &mut Client,
    store: &PgStore,
    vector: &[f32],
    filter: &Filter,
    limit: usize,
) -> Result<Vec<i64>> {
    let Some(model) = meta_get(client, store, MODEL_KEY)? else {
        return Ok(Vec::new());
    };
    let mut clause = clause_for(client, store, filter, 4)?;
    let operator = if store.index() == HNSW { "<=>" } else { "<->" };
    let sql = format!(
        "SELECT p.id FROM {passages} p
         JOIN {embeddings} e ON e.collection = p.collection AND e.text_hash = p.text_hash
              AND e.model = $2
         WHERE p.collection = $1{cond}
         ORDER BY e.vec {operator} $3::text::vector, p.id
         LIMIT ${n}",
        passages = table(store.schema(), "passages"),
        embeddings = table(store.schema(), "embeddings"),
        cond = clause.and_sql(),
        n = 4 + clause.params.len(),
    );
    let mut params: Vec<Box<dyn ToSql + Sync>> = vec![
        Box::new(store.collection().to_owned()),
        Box::new(model),
        Box::new(vector_text(vector)),
    ];
    params.append(&mut clause.params);
    params.push(Box::new(limit_i64(limit)?));
    let mut tx = client.transaction().map_err(|err| db_error(&err))?;
    if store.index() == HNSW {
        let ef = ef_search(limit).to_string();
        tx.execute("SELECT set_config('hnsw.ef_search', $1, true)", &[&ef])
            .map_err(|err| db_error(&err))?;
    }
    let ids = ids_in(&mut tx, &sql, &params)?;
    tx.commit().map_err(|err| db_error(&err))?;
    Ok(ids)
}

/// The passages with these ids, in the order given.
pub fn passages(client: &mut Client, store: &PgStore, ids: &[i64]) -> Result<Vec<Found>> {
    let sql = format!(
        "SELECT id, file, heading_path, start_line, end_line, text, page_start, page_end
         FROM {} WHERE collection = $1 AND id = $2",
        table(store.schema(), "passages")
    );
    one_by_one(client, store, &sql, ids)
}

/// The parents with these ids, in the order given.
pub fn parents(client: &mut Client, store: &PgStore, ids: &[i64]) -> Result<Vec<Found>> {
    let sql = format!(
        "SELECT id, file, heading_path, start_line, end_line, text, page_start, page_end
         FROM {} WHERE collection = $1 AND id = $2",
        table(store.schema(), "parents")
    );
    one_by_one(client, store, &sql, ids)
}

/// The parent of each passage with these ids, in the order given.
pub fn parent_ids(client: &mut Client, store: &PgStore, ids: &[i64]) -> Result<Vec<Option<i64>>> {
    let sql = format!(
        "SELECT parent_id FROM {} WHERE collection = $1 AND id = $2",
        table(store.schema(), "passages")
    );
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let row = client
            .query_one(&sql, &[&store.collection(), id])
            .map_err(|err| db_error(&err))?;
        found.push(row.get(0));
    }
    Ok(found)
}

/// Hashes of the passage texts that have a vector for `model`.
pub fn cached_hashes(client: &mut Client, store: &PgStore, model: &str) -> Result<HashSet<String>> {
    let sql = format!(
        "SELECT text_hash FROM {} WHERE collection = $1 AND model = $2",
        table(store.schema(), "embeddings")
    );
    let rows = client
        .query(&sql, &[&store.collection(), &model])
        .map_err(|err| db_error(&err))?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// A metadata value of the collection, if it is set.
pub fn meta_get(client: &mut Client, store: &PgStore, key: &str) -> Result<Option<String>> {
    let sql = format!(
        "SELECT value FROM {} WHERE collection = $1 AND key = $2",
        table(store.schema(), "meta")
    );
    let row = client
        .query_opt(&sql, &[&store.collection(), &key])
        .map_err(|err| db_error(&err))?;
    Ok(row.map(|row| row.get(0)))
}

/// Whether the schema's tables exist: the `meta` table is the last one `prepare` creates.
pub fn prepared(client: &mut Client, store: &PgStore) -> Result<bool> {
    let name = format!("\"{}\".meta", store.schema());
    let row = client
        .query_one("SELECT to_regclass($1) IS NOT NULL", &[&name])
        .map_err(|err| db_error(&err))?;
    Ok(row.get(0))
}

/// Every file record of the collection, sorted by path.
pub fn files(client: &mut Client, store: &PgStore) -> Result<Vec<FileRecord>> {
    let sql = format!(
        "SELECT path, size, mtime_ns, sha256, skipped, fields_ok FROM {}
         WHERE collection = $1 ORDER BY path",
        table(store.schema(), "files")
    );
    let rows = client
        .query(&sql, &[&store.collection()])
        .map_err(|err| db_error(&err))?;
    Ok(rows
        .iter()
        .map(|row| {
            let fields_ok: i32 = row.get(5);
            FileRecord {
                path: row.get(0),
                size: row.get(1),
                mtime_ns: row.get(2),
                sha256: row.get(3),
                skipped: row.get(4),
                fields_ok: fields_ok != 0,
            }
        })
        .collect())
}

/// How many files and passages the collection holds.
pub fn counts(client: &mut Client, store: &PgStore) -> Result<Counts> {
    let files = count(client, store, "files", None)?;
    let passages = count(client, store, "passages", None)?;
    Ok(Counts { files, passages })
}

/// Paths of the files read without a skip reason that produced no passages, sorted.
pub fn empty_files(client: &mut Client, store: &PgStore) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT f.path FROM {files} f
         WHERE f.collection = $1 AND f.skipped IS NULL
           AND NOT EXISTS (SELECT 1 FROM {passages} p
                           WHERE p.collection = f.collection AND p.file = f.path)
         ORDER BY f.path",
        files = table(store.schema(), "files"),
        passages = table(store.schema(), "passages"),
    );
    let rows = client
        .query(&sql, &[&store.collection()])
        .map_err(|err| db_error(&err))?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// How many files have a YAML block that could not be read.
pub fn unreadable_count(client: &mut Client, store: &PgStore) -> Result<usize> {
    count(
        client,
        store,
        "files",
        Some("skipped IS NULL AND fields_ok = 0"),
    )
}

/// The path and modification time of each file, for the built-in conditions of a filter.
pub fn file_times(client: &mut Client, store: &PgStore) -> Result<Vec<(String, i64)>> {
    let sql = format!(
        "SELECT path, mtime_ns FROM {} WHERE collection = $1",
        table(store.schema(), "files")
    );
    let rows = client
        .query(&sql, &[&store.collection()])
        .map_err(|err| db_error(&err))?;
    Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
}

/// The condition of a filter over passages, numbered from `first`; empty when there is none.
fn clause_for(
    client: &mut Client,
    store: &PgStore,
    filter: &Filter,
    first: usize,
) -> Result<Clause> {
    if filter.is_empty() {
        return Ok(Clause::empty());
    }
    let files = file_times(client, store)?;
    Ok(filter_sql::translate(store.schema(), filter, &files, first)?.unwrap_or_else(Clause::empty))
}

fn count(client: &mut Client, store: &PgStore, name: &str, extra: Option<&str>) -> Result<usize> {
    let cond = extra.map(|text| format!(" AND {text}")).unwrap_or_default();
    let sql = format!(
        "SELECT count(*) FROM {} WHERE collection = $1{cond}",
        table(store.schema(), name)
    );
    let row = client
        .query_one(&sql, &[&store.collection()])
        .map_err(|err| db_error(&err))?;
    let n: i64 = row.get(0);
    usize::try_from(n).map_err(|_| Error::Internal("a count is negative".to_owned()))
}

fn ids_of(client: &mut Client, sql: &str, params: &[Box<dyn ToSql + Sync>]) -> Result<Vec<i64>> {
    let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p.as_ref()).collect();
    let rows = client.query(sql, &refs).map_err(|err| db_error(&err))?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

fn ids_in(
    tx: &mut postgres::Transaction<'_>,
    sql: &str,
    params: &[Box<dyn ToSql + Sync>],
) -> Result<Vec<i64>> {
    let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p.as_ref()).collect();
    let rows = tx.query(sql, &refs).map_err(|err| db_error(&err))?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

fn one_by_one(client: &mut Client, store: &PgStore, sql: &str, ids: &[i64]) -> Result<Vec<Found>> {
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let row = client
            .query_one(sql, &[&store.collection(), id])
            .map_err(|err| db_error(&err))?;
        found.push(found_row(&row)?);
    }
    Ok(found)
}

/// A passage or parent row: id, file, heading, lines, text and pages.
fn found_row(row: &Row) -> Result<Found> {
    let id: i64 = row.get(0);
    let start: i32 = row.get(3);
    let end: i32 = row.get(4);
    let page_start: Option<i32> = row.get(6);
    let page_end: Option<i32> = row.get(7);
    Ok(Found {
        id,
        entry: Entry {
            file: row.get(1),
            passage: Passage {
                heading_path: row.get(2),
                start_line: to_usize(start)?,
                end_line: to_usize(end)?,
                page_start: page_start.map(to_usize).transpose()?,
                page_end: page_end.map(to_usize).transpose()?,
                text: row.get(5),
            },
            context: String::new(),
        },
    })
}

fn to_usize(n: i32) -> Result<usize> {
    usize::try_from(n).map_err(|_| Error::Internal(format!("a stored line number is {n}")))
}

fn limit_i64(limit: usize) -> Result<i64> {
    i64::try_from(limit).map_err(|_| Error::Internal("the limit is too large".to_owned()))
}

/// Bytes of the rows this collection holds, summed over its six tables, as the server stores
/// them: row data without the indexes. Other collections of the schema are not counted.
pub fn collection_bytes(client: &mut Client, store: &PgStore) -> Result<i64> {
    let mut total = 0_i64;
    for name in [
        "files",
        "parents",
        "passages",
        "fields",
        "embeddings",
        "meta",
    ] {
        let sql = format!(
            "SELECT COALESCE(SUM(pg_column_size(t.*)), 0)::bigint FROM {} t WHERE t.collection = $1",
            table(store.schema(), name)
        );
        let row = client
            .query_one(&sql, &[&store.collection()])
            .map_err(|err| db_error(&err))?;
        total += row.get::<_, i64>(0);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ef_search_is_at_least_a_hundred_and_the_limit() {
        assert_eq!(ef_search(10), 100);
        assert_eq!(ef_search(250), 250);
    }
}
