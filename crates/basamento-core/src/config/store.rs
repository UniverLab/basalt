//! `[store]` of `basamento.toml`: the backend (`sqlite`, `pgvector` or `qdrant`), and for Postgres
//! the name of the variable that holds the address, the schema, the collection key and the index
//! kind; for Qdrant the URL, the collection and the name of the variable that holds the API key.
//! The address and the key themselves are never read from the file.

use std::path::Path;

use toml::Table;

use super::read::{check_keys, choice, fail, text, valid_variable_name, wrong};
use super::{Pgvector, Qdrant, Store, INDEXES, STORE_TYPES};
use crate::error::Result;
use crate::qdrant::url::check_url;

pub(super) fn store(path: &Path, table: &Table, type_required: bool) -> Result<Store> {
    let kind = choice(
        path,
        "store",
        table,
        "type",
        STORE_TYPES,
        type_required,
        "sqlite",
    )?;
    if kind == "qdrant" {
        check_keys(
            path,
            "[store]",
            table,
            &["type", "url", "collection", "api_key_env"],
        )?;
        let qdrant = qdrant(path, table)?;
        return Ok(Store {
            kind,
            pgvector: None,
            qdrant: Some(qdrant),
        });
    }
    check_keys(
        path,
        "[store]",
        table,
        &["type", "url_env", "schema", "collection", "index"],
    )?;
    if kind != "pgvector" {
        return match PGVECTOR_KEYS.iter().find(|key| table.contains_key(**key)) {
            Some(key) => Err(fail(
                path,
                format!("[store] {key} applies only to type = \"pgvector\""),
            )),
            None => Ok(Store {
                kind,
                pgvector: None,
                qdrant: None,
            }),
        };
    }
    let pgvector = pgvector(path, table)?;
    Ok(Store {
        kind,
        pgvector: Some(pgvector),
        qdrant: None,
    })
}

/// The keys that only `type = "pgvector"` accepts.
const PGVECTOR_KEYS: &[&str] = &["url_env", "schema", "collection", "index"];

/// The Qdrant settings of `[store]`: the URL (checked by [`check_url`]), the collection name and
/// the name of the variable that holds the API key, when there is one.
fn qdrant(path: &Path, table: &Table) -> Result<Qdrant> {
    let url = text(path, "store", table, "url")?
        .ok_or_else(|| fail(path, "[store] url is required for type = \"qdrant\""))?;
    check_url(&url).map_err(|message| fail(path, format!("[store] url {message}")))?;
    let collection = text(path, "store", table, "collection")?
        .ok_or_else(|| fail(path, "[store] collection is required for type = \"qdrant\""))?;
    if collection.is_empty() {
        return Err(wrong(path, "store", "collection", "a name, not empty"));
    }
    let api_key_env = text(path, "store", table, "api_key_env")?;
    if let Some(name) = &api_key_env {
        if !valid_variable_name(name) {
            return Err(fail(
                path,
                "[store] api_key_env must name an environment variable, not the key itself",
            ));
        }
    }
    Ok(Qdrant {
        url,
        collection,
        api_key_env,
    })
}

/// The Postgres settings of `[store]`: the variable name, the schema, the collection key and
/// the index kind. Only the variable's name is kept.
fn pgvector(path: &Path, table: &Table) -> Result<Pgvector> {
    let url_env = text(path, "store", table, "url_env")?
        .ok_or_else(|| fail(path, "[store] url_env is required for type = \"pgvector\""))?;
    if !valid_variable_name(&url_env) {
        return Err(fail(
            path,
            "[store] url_env must name an environment variable, not the address itself",
        ));
    }
    let schema = text(path, "store", table, "schema")?.unwrap_or_else(|| "basamento".to_owned());
    if !valid_schema(&schema) {
        return Err(wrong(
            path,
            "store",
            "schema",
            "1 to 63 letters, digits or _",
        ));
    }
    let collection = text(path, "store", table, "collection")?;
    if collection.as_deref().is_some_and(str::is_empty) {
        return Err(wrong(path, "store", "collection", "a name, not empty"));
    }
    let index = choice(path, "store", table, "index", INDEXES, false, "exact")?;
    Ok(Pgvector {
        url_env,
        schema,
        collection,
        index,
    })
}

/// A Postgres schema name: 1 to 63 ASCII letters, digits or `_`. Nothing else is ever
/// spliced into SQL, so this check is what keeps the name safe.
pub fn valid_schema(name: &str) -> bool {
    (1..=63).contains(&name.len()) && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::read::parse;

    fn store_of(text: &str) -> Result<Store> {
        parse(Path::new("basamento.toml"), text).map(|file| file.base.store)
    }

    fn refused(text: &str) -> String {
        store_of(text).expect_err("refused").to_string()
    }

    #[test]
    fn pgvector_reads_the_variable_name_and_defaults_the_schema_and_index() {
        let store = store_of("[store]\ntype = \"pgvector\"\nurl_env = \"BASAMENTO_PG\"\n")
            .expect("accepted");
        assert_eq!(store.kind, "pgvector");
        assert_eq!(
            store.pgvector,
            Some(Pgvector {
                url_env: "BASAMENTO_PG".to_owned(),
                schema: "basamento".to_owned(),
                collection: None,
                index: "exact".to_owned(),
            })
        );
    }

    #[test]
    fn pgvector_reads_an_explicit_schema_collection_and_hnsw_index() {
        let store = store_of(
            "[store]\ntype = \"pgvector\"\nurl_env = \"PG\"\nschema = \"team_2\"\ncollection = \"notes@prod\"\nindex = \"hnsw\"\n",
        )
        .expect("accepted");
        let pg = store.pgvector.expect("pgvector settings");
        assert_eq!(pg.schema, "team_2");
        assert_eq!(pg.collection.as_deref(), Some("notes@prod"));
        assert_eq!(pg.index, "hnsw");
    }

    #[test]
    fn the_address_itself_is_refused_in_the_file() {
        let message = refused("[store]\ntype = \"pgvector\"\nurl_env = \"postgres://u:p@h/d\"\n");
        assert!(
            message.contains("url_env must name an environment variable"),
            "{message}"
        );
        assert!(!message.contains("postgres://"), "{message}");
    }

    #[test]
    fn pgvector_needs_its_variable_and_a_valid_schema_and_index() {
        assert!(refused("[store]\ntype = \"pgvector\"\n").contains("url_env is required"));
        let schema =
            refused("[store]\ntype = \"pgvector\"\nurl_env = \"PG\"\nschema = \"bad-name\"\n");
        assert!(schema.contains("schema must be"), "{schema}");
        let index = refused("[store]\ntype = \"pgvector\"\nurl_env = \"PG\"\nindex = \"ivf\"\n");
        assert!(index.contains("index"), "{index}");
    }

    #[test]
    fn the_postgres_keys_are_refused_for_sqlite() {
        let message = refused("[store]\nurl_env = \"PG\"\n");
        assert!(
            message.contains("applies only to type = \"pgvector\""),
            "{message}"
        );
    }

    #[test]
    fn an_empty_collection_key_is_refused_and_an_index_kind_is_checked() {
        let message =
            refused("[store]\ntype = \"pgvector\"\nurl_env = \"PG\"\ncollection = \"\"\n");
        assert!(message.contains("collection"), "{message}");
        let index = refused("[store]\ntype = \"pgvector\"\nurl_env = \"PG\"\nindex = \"ivf\"\n");
        assert!(index.contains("index"), "{index}");
    }

    #[test]
    fn qdrant_reads_the_url_collection_and_key_variable() {
        let store = store_of(
            "[store]\ntype = \"qdrant\"\nurl = \"http://localhost:6333\"\ncollection = \"notes\"\napi_key_env = \"BASAMENTO_QDRANT_KEY\"\n",
        )
        .expect("accepted");
        assert_eq!(store.kind, "qdrant");
        let qdrant = store.qdrant.expect("qdrant settings");
        assert_eq!(qdrant.url, "http://localhost:6333");
        assert_eq!(qdrant.collection, "notes");
        assert_eq!(qdrant.api_key_env.as_deref(), Some("BASAMENTO_QDRANT_KEY"));
    }

    #[test]
    fn qdrant_refuses_a_plain_remote_address_and_a_key_in_the_file() {
        let remote = refused("[store]\ntype = \"qdrant\"\nurl = \"http://db.example.com:6333\"\ncollection = \"n\"\n");
        assert!(remote.contains("url"), "{remote}");
        assert!(!remote.contains("db.example.com"), "{remote}");
        let key = refused("[store]\ntype = \"qdrant\"\nurl = \"https://db.example.com\"\ncollection = \"n\"\napi_key = \"x\"\n");
        assert!(key.contains("secret"), "{key}");
        let named = refused("[store]\ntype = \"qdrant\"\nurl = \"https://db.example.com\"\ncollection = \"n\"\napi_key_env = \"sk-live-123\"\n");
        assert!(named.contains("api_key_env"), "{named}");
        assert!(!named.contains("sk-live-123"), "{named}");
    }

    #[test]
    fn pgvector_keys_are_refused_for_qdrant_and_qdrant_keys_for_sqlite() {
        let mixed = refused("[store]\ntype = \"qdrant\"\nurl = \"http://127.0.0.1:6333\"\ncollection = \"n\"\nurl_env = \"PG\"\n");
        assert!(mixed.contains("url_env"), "{mixed}");
        let sqlite = refused("[store]\nurl = \"http://127.0.0.1:6333\"\n");
        assert!(sqlite.contains("url"), "{sqlite}");
    }

    #[test]
    fn a_sqlite_store_has_no_postgres_settings() {
        let store = store_of("[store]\ntype = \"sqlite\"\n").expect("accepted");
        assert_eq!(store.kind, "sqlite");
        assert_eq!(store.pgvector, None);
        assert_eq!(store.qdrant, None);
    }
}
