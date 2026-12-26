//! `PgStore`: the [`Store`] contract over Postgres. One connection serves one collection, under
//! its key in the shared tables of its schema.

use std::collections::HashSet;
use std::sync::Mutex;

use postgres::{Client, NoTls};
use postgres_rustls::tokio_rustls::rustls::{self, ClientConfig};
use postgres_rustls::MakeTlsConnector;

use super::address::{self, Transport};
use super::sql::{admin_sql, check_schema, needed_for, setup_error};
use super::{fields, read, write};
use crate::contract::{Commit, Counts, FieldSummary, FileRecord, Found, Store, WordRule};
use crate::error::{Error, Result};
use crate::filter::Filter;
use crate::migrate::Layout;

/// An open Postgres store for one collection.
pub struct PgStore {
    client: Mutex<Client>,
    schema: String,
    collection: String,
    index: String,
    /// The address as `status` shows it: host, port and database, never a password.
    shown: String,
}

impl PgStore {
    /// Connects with the address in `url` (the value of the variable `[store] url_env` names).
    /// The error never repeats the address.
    pub fn connect(url: &str, schema: &str, collection: &str, index: &str) -> Result<Self> {
        check_schema(schema)?;
        let mut config = address::parse(url).map_err(|message| Error::Store { message })?;
        let transport =
            address::prepare(&mut config).map_err(|message| Error::Store { message })?;
        let shown = address::describe(&config);
        let client = match transport {
            Transport::Plain => config.connect(NoTls),
            Transport::Tls => config.connect(MakeTlsConnector::new(tls_connector()?)),
        }
        .map_err(|err| Error::Store {
            message: format!(
                "cannot connect to the Postgres server at {shown}: {}",
                server_words(&err)
            ),
        })?;
        Ok(Self {
            client: Mutex::new(client),
            schema: schema.to_owned(),
            collection: collection.to_owned(),
            index: index.to_owned(),
            shown,
        })
    }

    /// Creates the schema and tables for vectors of `dims` values, if they are not there. A
    /// missing privilege or extension fails with the SQL an administrator has to run.
    pub fn prepare(&self, dims: usize) -> Result<()> {
        let sql = admin_sql(&self.schema, dims, &self.index);
        let mut client = self.lock()?;
        client.batch_execute(&sql).map_err(|err| {
            match err.code().and_then(|code| needed_for(code.code())) {
                Some(needed) => setup_error(needed, &self.schema, dims, &self.index),
                None => db_error(&err),
            }
        })
    }

    /// Takes the writer lock of this collection; a second sync of it gets [`Error::Busy`].
    pub fn lock_writer(&self) -> Result<()> {
        let key = format!("{}/{}", self.schema, self.collection);
        let mut client = self.lock()?;
        let row = client
            .query_one("SELECT pg_try_advisory_lock(hashtext($1))", &[&key])
            .map_err(|err| db_error(&err))?;
        let taken: bool = row.get(0);
        if taken {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }

    /// The collection's schema, as checked.
    #[must_use]
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// The collection key in the shared tables.
    #[must_use]
    pub fn collection(&self) -> &str {
        &self.collection
    }

    /// The index kind the tables were prepared with: `exact` or `hnsw`.
    #[must_use]
    pub fn index(&self) -> &str {
        &self.index
    }

    /// The connection, locked. A poisoned lock is an internal error.
    pub(super) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Client>> {
        self.client
            .lock()
            .map_err(|_| Error::Internal("the Postgres connection is poisoned".to_owned()))
    }

    /// The server version of the vector extension, as the status command shows it.
    pub fn extension_version(&self) -> Result<Option<String>> {
        let mut client = self.lock()?;
        let row = client
            .query_opt(
                "SELECT extversion FROM pg_extension WHERE extname = 'vector'",
                &[],
            )
            .map_err(|err| db_error(&err))?;
        Ok(row.map(|row| row.get(0)))
    }
}

/// The TLS settings: the system's certificates, checked.
fn tls_connector() -> Result<postgres_rustls::tokio_rustls::TlsConnector> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        // A certificate the store cannot read is skipped; the others still check the server.
        let _ = roots.add(cert);
    }
    let config = ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| Error::Store {
        message: format!("TLS settings cannot be made: {err}"),
    })?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(postgres_rustls::tokio_rustls::TlsConnector::from(
        std::sync::Arc::new(config),
    ))
}

/// A database error as the store reports it. The driver's text names no address or password.
pub(super) fn db_error(err: &postgres::Error) -> Error {
    Error::Store {
        message: format!("the Postgres store failed: {}", server_words(err)),
    }
}

/// What the server said, as the SQLSTATE and its message. The driver's own text is never shown:
/// it can carry the connection settings.
pub(super) fn server_words(err: &postgres::Error) -> String {
    match err.as_db_error() {
        Some(db) => format!("{} (SQLSTATE {})", db.message(), db.code().code()),
        None => "the connection to the server was lost or refused".to_owned(),
    }
}

impl Store for PgStore {
    fn report(&self) -> Result<Vec<(String, String)>> {
        let version = self
            .extension_version()?
            .unwrap_or_else(|| "not installed".to_owned());
        let bytes = {
            let mut client = self.lock()?;
            read::collection_bytes(&mut client, self)?
        };
        Ok(vec![
            ("connection".to_owned(), self.shown.clone()),
            ("schema".to_owned(), self.schema.clone()),
            ("vector extension".to_owned(), version),
            ("collection size".to_owned(), format!("{bytes} bytes")),
        ])
    }

    fn apply(&mut self, commit: &Commit) -> Result<()> {
        let schema = self.schema.clone();
        let collection = self.collection.clone();
        let mut client = self.lock()?;
        write::apply(&mut client, &schema, &collection, commit)
    }

    fn files(&self) -> Result<Vec<FileRecord>> {
        let mut client = self.lock()?;
        read::files(&mut client, self)
    }

    fn search_words(
        &self,
        text: &str,
        rule: WordRule,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let mut client = self.lock()?;
        read::search_words(&mut client, self, text, rule, filter, limit)
    }

    fn search_vector(&self, vector: &[f32], filter: &Filter, limit: usize) -> Result<Vec<i64>> {
        let mut client = self.lock()?;
        read::search_vector(&mut client, self, vector, filter, limit)
    }

    fn passages(&self, ids: &[i64]) -> Result<Vec<Found>> {
        let mut client = self.lock()?;
        read::passages(&mut client, self, ids)
    }

    fn parents(&self, ids: &[i64]) -> Result<Vec<Found>> {
        let mut client = self.lock()?;
        read::parents(&mut client, self, ids)
    }

    fn parent_ids(&self, ids: &[i64]) -> Result<Vec<Option<i64>>> {
        let mut client = self.lock()?;
        read::parent_ids(&mut client, self, ids)
    }

    fn cached_hashes(&self, model: &str) -> Result<HashSet<String>> {
        let mut client = self.lock()?;
        read::cached_hashes(&mut client, self, model)
    }

    fn store_vectors(&mut self, model: &str, items: &[(&str, &[f32])]) -> Result<()> {
        let mut client = self.lock()?;
        write::store_vectors(&mut client, self, model, items)
    }

    fn meta_get(&self, key: &str) -> Result<Option<String>> {
        let mut client = self.lock()?;
        read::meta_get(&mut client, self, key)
    }

    fn meta_set(&mut self, key: &str, value: &str) -> Result<()> {
        let mut client = self.lock()?;
        write::meta_set(&mut client, self, key, value)
    }

    fn counts(&self) -> Result<Counts> {
        let mut client = self.lock()?;
        read::counts(&mut client, self)
    }

    fn layout(&self) -> Result<Layout> {
        Ok(Layout::Current)
    }

    fn prepared(&self) -> Result<bool> {
        let mut client = self.lock()?;
        read::prepared(&mut client, self)
    }

    fn empty_files(&self) -> Result<Vec<String>> {
        let mut client = self.lock()?;
        read::empty_files(&mut client, self)
    }

    fn fields_summary(&self) -> Result<Vec<FieldSummary>> {
        let mut client = self.lock()?;
        fields::summary(&mut client, self)
    }

    fn field_exists(&self, name: &str) -> Result<bool> {
        let mut client = self.lock()?;
        fields::exists(&mut client, self, name)
    }

    fn unreadable_count(&self) -> Result<usize> {
        let mut client = self.lock()?;
        read::unreadable_count(&mut client, self)
    }
}
