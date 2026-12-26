//! The SQL of the Postgres store: the one generator of the script an administrator runs, the
//! placeholders for parameters, and the mapping of the errors that mean the script is needed.
//!
//! Values never go into the SQL text: they are parameters. The only text spliced in is the
//! schema name, which [`valid_schema`](crate::config::store::valid_schema) has checked.

use crate::config::store::valid_schema;
use crate::error::Error;

/// Index kinds the tables can carry.
pub const HNSW: &str = "hnsw";

/// Builds the script an administrator runs to prepare `schema` for `dims`-long vectors.
/// The extensions go in `public`, because the search calls `public.unaccent`.
///
/// Every table has a `collection` key, so several collections can share the schema.
#[must_use]
pub fn admin_sql(schema: &str, dims: usize, index: &str) -> String {
    let mut sql = String::new();
    sql.push_str("CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;\n");
    sql.push_str("CREATE EXTENSION IF NOT EXISTS unaccent WITH SCHEMA public;\n");
    sql.push_str(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\";\n"));
    sql.push_str(&tables(schema, dims));
    if index == HNSW {
        sql.push_str(&format!(
            "CREATE INDEX IF NOT EXISTS \"{schema}_embeddings_hnsw\" ON \"{schema}\".embeddings \
             USING hnsw (vec vector_cosine_ops) WITH (m = 16, ef_construction = 64);\n"
        ));
    }
    sql
}

fn tables(schema: &str, dims: usize) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS \"{schema}\".files (\
         collection text NOT NULL, path text NOT NULL, size bigint NOT NULL, \
         mtime_ns bigint NOT NULL, sha256 text NOT NULL, skipped text, \
         fields_ok integer NOT NULL DEFAULT 0, PRIMARY KEY (collection, path));\n\
         CREATE TABLE IF NOT EXISTS \"{schema}\".parents (\
         collection text NOT NULL, id bigint NOT NULL, file text NOT NULL, \
         heading_path text NOT NULL, start_line integer NOT NULL, end_line integer NOT NULL, \
         text text NOT NULL, page_start integer, page_end integer, \
         PRIMARY KEY (collection, id));\n\
         CREATE TABLE IF NOT EXISTS \"{schema}\".passages (\
         collection text NOT NULL, id bigint NOT NULL, file text NOT NULL, \
         heading_path text NOT NULL, start_line integer NOT NULL, end_line integer NOT NULL, \
         text text NOT NULL, text_hash text NOT NULL, page_start integer, page_end integer, \
         context text, parent_id bigint, tsv tsvector NOT NULL, \
         PRIMARY KEY (collection, id));\n\
         CREATE INDEX IF NOT EXISTS \"{schema}_passages_tsv\" ON \"{schema}\".passages USING gin (tsv);\n\
         CREATE TABLE IF NOT EXISTS \"{schema}\".fields (\
         collection text NOT NULL, file text NOT NULL, name text NOT NULL, \
         kind text NOT NULL, is_list boolean NOT NULL, text text, num double precision);\n\
         CREATE INDEX IF NOT EXISTS \"{schema}_fields_by_name\" ON \"{schema}\".fields (collection, name, kind, file);\n\
         CREATE TABLE IF NOT EXISTS \"{schema}\".embeddings (\
         collection text NOT NULL, model text NOT NULL, text_hash text NOT NULL, \
         vec vector({dims}) NOT NULL, PRIMARY KEY (collection, model, text_hash));\n\
         CREATE TABLE IF NOT EXISTS \"{schema}\".meta (\
         collection text NOT NULL, key text NOT NULL, value text NOT NULL, \
         PRIMARY KEY (collection, key));\n"
    )
}

/// `$first, $first+1, ...` for `count` parameters, for an `IN` list or a `VALUES` row.
#[must_use]
pub fn placeholders(first: usize, count: usize) -> String {
    (first..first + count)
        .map(|n| format!("${n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The schema name, checked again before it is used in a statement.
pub fn check_schema(schema: &str) -> Result<(), Error> {
    if valid_schema(schema) {
        Ok(())
    } else {
        Err(Error::Config {
            path: std::path::PathBuf::from("basamento.toml"),
            message: "[store] schema must be 1 to 63 letters, digits or _".to_owned(),
        })
    }
}

/// What a failed statement means, when the fix is an administrator's script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needed {
    /// Insufficient privilege (42501): the role cannot create the schema, tables or extensions.
    Privilege,
    /// The extension's library is not installed on the server (58P01).
    Extension,
    /// The server does not support the feature asked for, such as hnsw on an old pgvector (0A000).
    Feature,
}

/// Maps a SQLSTATE to the fix an administrator must make, if it is one.
#[must_use]
pub fn needed_for(sqlstate: &str) -> Option<Needed> {
    match sqlstate {
        "42501" => Some(Needed::Privilege),
        "58P01" => Some(Needed::Extension),
        "0A000" => Some(Needed::Feature),
        _ => None,
    }
}

/// The error for a failed setup: it carries the script to run, so the person can hand it over.
#[must_use]
pub fn setup_error(needed: Needed, schema: &str, dims: usize, index: &str) -> Error {
    let reason = match needed {
        Needed::Privilege => {
            "the database role may not create the schema, the tables or the extensions"
        }
        Needed::Extension => "the vector or unaccent extension is not installed on the server",
        Needed::Feature => "the server does not support what the index asks for",
    };
    Error::Store {
        message: format!(
            "The Postgres store cannot be prepared: {reason}. An administrator runs this SQL once, as a role that may create extensions, then `basamento sync` again:\n\n{}",
            admin_sql(schema, dims, index)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_makes_both_extensions_in_public_and_the_schema() {
        let sql = admin_sql("basamento", 384, "exact");
        assert!(sql.contains("CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;"));
        assert!(sql.contains("CREATE EXTENSION IF NOT EXISTS unaccent WITH SCHEMA public;"));
        assert!(sql.contains("CREATE SCHEMA IF NOT EXISTS \"basamento\";"));
    }

    #[test]
    fn every_table_is_keyed_by_collection_and_the_vector_size_is_in_the_script() {
        let sql = admin_sql("lab", 1536, "exact");
        for table in [
            "files",
            "parents",
            "passages",
            "fields",
            "embeddings",
            "meta",
        ] {
            assert!(
                sql.contains(&format!("\"lab\".{table} (")),
                "missing {table}"
            );
        }
        assert_eq!(sql.matches("collection text NOT NULL").count(), 6);
        assert!(sql.contains("vec vector(1536)"));
    }

    #[test]
    fn hnsw_adds_a_cosine_index_and_exact_does_not() {
        let hnsw = admin_sql("basamento", 384, "hnsw");
        assert!(
            hnsw.contains("USING hnsw (vec vector_cosine_ops) WITH (m = 16, ef_construction = 64)")
        );
        assert!(!admin_sql("basamento", 384, "exact").contains("USING hnsw"));
    }

    #[test]
    fn placeholders_number_from_the_first_one_asked() {
        assert_eq!(placeholders(1, 3), "$1, $2, $3");
        assert_eq!(placeholders(4, 2), "$4, $5");
        assert_eq!(placeholders(1, 0), "");
    }

    #[test]
    fn only_the_three_states_that_need_an_administrator_are_mapped() {
        assert_eq!(needed_for("42501"), Some(Needed::Privilege));
        assert_eq!(needed_for("58P01"), Some(Needed::Extension));
        assert_eq!(needed_for("0A000"), Some(Needed::Feature));
        assert_eq!(needed_for("23505"), None);
    }

    #[test]
    fn a_setup_error_carries_the_script_and_the_store_code() {
        let error = setup_error(Needed::Extension, "basamento", 384, "exact");
        assert_eq!(error.code(), "store");
        let text = error.to_string();
        assert!(
            text.contains("CREATE EXTENSION IF NOT EXISTS unaccent"),
            "{text}"
        );
    }

    #[test]
    fn a_schema_name_with_anything_else_is_refused() {
        assert!(check_schema("basamento_2").is_ok());
        assert!(check_schema("bad\"name").is_err());
        assert!(check_schema("a.b").is_err());
    }
}
