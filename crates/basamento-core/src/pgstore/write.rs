//! The writes of the Postgres store. A sync's writes go in one transaction, so a failure leaves
//! the collection as it was; vectors are keyed by the hash of their text, as in SQLite.

use postgres::{Client, Transaction};

use super::store::{db_error, PgStore};
use crate::contract::{Commit, Entry, FileRecord, CHUNKING_KEY, MODEL_KEY};
use crate::error::{Error, Result};
use crate::frontmatter::Field;

/// The table `name` of `schema`, quoted. The schema was checked when the store was opened.
pub(super) fn table(schema: &str, name: &str) -> String {
    format!("\"{schema}\".{name}")
}

/// Applies one sync's writes in a single transaction.
pub fn apply(client: &mut Client, schema: &str, collection: &str, commit: &Commit) -> Result<()> {
    let mut tx = client.transaction().map_err(|err| db_error(&err))?;
    let scope = Scope { schema, collection };
    for file in &commit.drop_files {
        drop_file(&mut tx, &scope, file)?;
    }
    for (file, fields) in &commit.fields {
        insert_fields(&mut tx, &scope, file, fields)?;
    }
    let parent_of = insert_parents(&mut tx, &scope, &commit.parents, commit.passages.len())?;
    let first = next_id(&mut tx, &scope, "passages")?;
    for (id, ((entry, hash), parent)) in (first..).zip(commit.passages.iter().zip(parent_of)) {
        ensure_vector(&mut tx, &scope, &commit.model, hash, &entry.file)?;
        insert_passage(&mut tx, &scope, id, entry, hash, parent)?;
    }
    for record in &commit.files {
        upsert_file(&mut tx, &scope, record)?;
    }
    set_meta(&mut tx, &scope, MODEL_KEY, &commit.model)?;
    set_meta(&mut tx, &scope, CHUNKING_KEY, &commit.chunking)?;
    tx.commit().map_err(|err| db_error(&err))
}

/// Stores vectors for passage texts, keyed by the hash of each text.
pub fn store_vectors(
    client: &mut Client,
    store: &PgStore,
    model: &str,
    items: &[(&str, &[f32])],
) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, model, text_hash, vec) VALUES ($1, $2, $3, $4::text::vector)
         ON CONFLICT (collection, model, text_hash) DO UPDATE SET vec = excluded.vec",
        table(store.schema(), "embeddings")
    );
    let mut tx = client.transaction().map_err(|err| db_error(&err))?;
    for (hash, vector) in items {
        tx.execute(
            &sql,
            &[&store.collection(), &model, hash, &vector_text(vector)],
        )
        .map_err(|err| db_error(&err))?;
    }
    tx.commit().map_err(|err| db_error(&err))
}

/// Sets a metadata value of the collection.
pub fn meta_set(client: &mut Client, store: &PgStore, key: &str, value: &str) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, key, value) VALUES ($1, $2, $3)
         ON CONFLICT (collection, key) DO UPDATE SET value = excluded.value",
        table(store.schema(), "meta")
    );
    client
        .execute(&sql, &[&store.collection(), &key, &value])
        .map(|_| ())
        .map_err(|err| db_error(&err))
}

/// The collection a write is for, with its schema.
pub(super) struct Scope<'a> {
    /// Schema that holds the tables.
    pub schema: &'a str,
    /// Collection the rows belong to.
    pub collection: &'a str,
}

/// A vector as the text pgvector reads: `[1,2,3]`.
#[must_use]
pub fn vector_text(vector: &[f32]) -> String {
    let parts: Vec<String> = vector.iter().map(|value| value.to_string()).collect();
    format!("[{}]", parts.join(","))
}

/// Removes a file's passages, parents, fields and record.
fn drop_file(tx: &mut Transaction<'_>, scope: &Scope<'_>, file: &str) -> Result<()> {
    for (name, column) in [
        ("parents", "file"),
        ("fields", "file"),
        ("passages", "file"),
        ("files", "path"),
    ] {
        let sql = format!(
            "DELETE FROM {} WHERE collection = $1 AND {column} = $2",
            table(scope.schema, name)
        );
        tx.execute(&sql, &[&scope.collection, &file])
            .map_err(|err| db_error(&err))?;
    }
    Ok(())
}

/// The id after the largest one of the collection's `table`, so ids stay unique.
fn next_id(tx: &mut Transaction<'_>, scope: &Scope<'_>, name: &str) -> Result<i64> {
    let sql = format!(
        "SELECT COALESCE(MAX(id), 0) + 1 FROM {} WHERE collection = $1",
        table(scope.schema, name)
    );
    let row = tx
        .query_one(&sql, &[&scope.collection])
        .map_err(|err| db_error(&err))?;
    Ok(row.get(0))
}

/// A passage must have its vector cached for the model before it is stored.
fn ensure_vector(
    tx: &mut Transaction<'_>,
    scope: &Scope<'_>,
    model: &str,
    hash: &str,
    file: &str,
) -> Result<()> {
    let sql = format!(
        "SELECT count(*) FROM {} WHERE collection = $1 AND model = $2 AND text_hash = $3",
        table(scope.schema, "embeddings")
    );
    let row = tx
        .query_one(&sql, &[&scope.collection, &model, &hash])
        .map_err(|err| db_error(&err))?;
    let count: i64 = row.get(0);
    if count == 0 {
        return Err(Error::Internal(format!(
            "no vector is cached for a passage of {file}"
        )));
    }
    Ok(())
}

fn insert_passage(
    tx: &mut Transaction<'_>,
    scope: &Scope<'_>,
    id: i64,
    entry: &Entry,
    hash: &str,
    parent: Option<i64>,
) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, id, file, heading_path, start_line, end_line, text,
         text_hash, page_start, page_end, context, parent_id, tsv)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
         to_tsvector('simple', public.unaccent($7)))",
        table(scope.schema, "passages")
    );
    let passage = &entry.passage;
    let start = to_i32(passage.start_line)?;
    let end = to_i32(passage.end_line)?;
    let page_start = passage.page_start.map(to_i32).transpose()?;
    let page_end = passage.page_end.map(to_i32).transpose()?;
    tx.execute(
        &sql,
        &[
            &scope.collection,
            &id,
            &entry.file,
            &passage.heading_path,
            &start,
            &end,
            &passage.text,
            &hash,
            &page_start,
            &page_end,
            &entry.context,
            &parent,
        ],
    )
    .map(|_| ())
    .map_err(|err| db_error(&err))
}

/// Stores the parents and returns, for each of the `count` passages, the id of its parent.
fn insert_parents(
    tx: &mut Transaction<'_>,
    scope: &Scope<'_>,
    parents: &[(Entry, Vec<usize>)],
    count: usize,
) -> Result<Vec<Option<i64>>> {
    let mut parent_of = vec![None; count];
    let first = next_id(tx, scope, "parents")?;
    let sql = format!(
        "INSERT INTO {} (collection, id, file, heading_path, start_line, end_line, text,
         page_start, page_end) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        table(scope.schema, "parents")
    );
    for (next, (parent, members)) in (first..).zip(parents) {
        let passage = &parent.passage;
        let start = to_i32(passage.start_line)?;
        let end = to_i32(passage.end_line)?;
        let page_start = passage.page_start.map(to_i32).transpose()?;
        let page_end = passage.page_end.map(to_i32).transpose()?;
        tx.execute(
            &sql,
            &[
                &scope.collection,
                &next,
                &parent.file,
                &passage.heading_path,
                &start,
                &end,
                &passage.text,
                &page_start,
                &page_end,
            ],
        )
        .map_err(|err| db_error(&err))?;
        for &member in members {
            if let Some(slot) = parent_of.get_mut(member) {
                *slot = Some(next);
            }
        }
    }
    Ok(parent_of)
}

/// Adds the rows of one file's fields: one row per value, a list giving one row per element.
fn insert_fields(
    tx: &mut Transaction<'_>,
    scope: &Scope<'_>,
    file: &str,
    fields: &[Field],
) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, file, name, kind, is_list, text, num)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        table(scope.schema, "fields")
    );
    for field in fields {
        for value in &field.values {
            let (kind, text, num) = super::filter_sql::stored_parts(value);
            tx.execute(
                &sql,
                &[
                    &scope.collection,
                    &file,
                    &field.name,
                    &kind,
                    &field.list,
                    &text,
                    &num,
                ],
            )
            .map_err(|err| db_error(&err))?;
        }
    }
    Ok(())
}

fn upsert_file(tx: &mut Transaction<'_>, scope: &Scope<'_>, record: &FileRecord) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, path, size, mtime_ns, sha256, skipped, fields_ok)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (collection, path) DO UPDATE SET size = excluded.size,
         mtime_ns = excluded.mtime_ns, sha256 = excluded.sha256, skipped = excluded.skipped,
         fields_ok = excluded.fields_ok",
        table(scope.schema, "files")
    );
    let fields_ok = i32::from(record.fields_ok);
    tx.execute(
        &sql,
        &[
            &scope.collection,
            &record.path,
            &record.size,
            &record.mtime_ns,
            &record.sha256,
            &record.skipped,
            &fields_ok,
        ],
    )
    .map(|_| ())
    .map_err(|err| db_error(&err))
}

fn set_meta(tx: &mut Transaction<'_>, scope: &Scope<'_>, key: &str, value: &str) -> Result<()> {
    let sql = format!(
        "INSERT INTO {} (collection, key, value) VALUES ($1, $2, $3)
         ON CONFLICT (collection, key) DO UPDATE SET value = excluded.value",
        table(scope.schema, "meta")
    );
    tx.execute(&sql, &[&scope.collection, &key, &value])
        .map(|_| ())
        .map_err(|err| db_error(&err))
}

fn to_i32(n: usize) -> Result<i32> {
    i32::try_from(n).map_err(|_| Error::Internal(format!("the number {n} is too large")))
}
