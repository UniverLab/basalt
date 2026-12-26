//! `[source]` of a remote `type` (`s3`, `azblob`, `gdrive`): the keys each one takes, the
//! variable names that hold its secrets, and the address rule of an endpoint.

use std::net::IpAddr;
use std::path::Path;

use toml::Table;

use super::read::{fail, text, valid_variable_name};
use super::Remote;
use crate::error::Result;

/// Keys a remote `type` accepts: the common ones and its own.
pub fn keys(kind: &str) -> Vec<&'static str> {
    let mut keys = vec!["type", "respect_gitignore", "watch"];
    keys.extend(match kind {
        "s3" => &[
            "bucket",
            "prefix",
            "region",
            "endpoint",
            "access_key_env",
            "secret_key_env",
            "session_token_env",
        ][..],
        "azblob" => &[
            "account",
            "container",
            "endpoint",
            "prefix",
            "account_key_env",
            "sas_token_env",
        ][..],
        _ => &["folder", "access_token_env"][..],
    });
    keys
}

/// Reads the keys of a remote `type` into its settings.
pub fn read(path: &Path, table: &Table, kind: &str) -> Result<Remote> {
    match kind {
        "s3" => Ok(Remote::S3 {
            bucket: required(path, table, kind, "bucket")?,
            prefix: text(path, "source", table, "prefix")?,
            region: text(path, "source", table, "region")?,
            endpoint: endpoint_setting(path, table)?,
            access_key_env: env_name(path, table, "access_key_env")?,
            secret_key_env: env_name(path, table, "secret_key_env")?,
            session_token_env: env_name(path, table, "session_token_env")?,
        }),
        "azblob" => Ok(Remote::Azblob {
            account: required(path, table, kind, "account")?,
            container: required(path, table, kind, "container")?,
            endpoint: endpoint_setting(path, table)?,
            prefix: text(path, "source", table, "prefix")?,
            account_key_env: env_name(path, table, "account_key_env")?,
            sas_token_env: env_name(path, table, "sas_token_env")?,
        }),
        _ => Ok(Remote::Gdrive {
            folder: required(path, table, kind, "folder")?,
            access_token_env: env_name(path, table, "access_token_env")?,
        }),
    }
}

fn required(path: &Path, table: &Table, kind: &str, key: &str) -> Result<String> {
    text(path, "source", table, key)?
        .ok_or_else(|| fail(path, format!("[source] {key} is required for type {kind}")))
}

/// The `endpoint` of an S3 or azblob source: https, or http only to this machine.
fn endpoint_setting(path: &Path, table: &Table) -> Result<Option<String>> {
    let endpoint = text(path, "source", table, "endpoint")?;
    if let Some(url) = &endpoint {
        if !endpoint_allowed(url) {
            return Err(fail(
                path,
                "[source] endpoint must be https, or http on localhost, 127.0.0.0/8 or ::1",
            ));
        }
    }
    Ok(endpoint)
}

/// A `*_env` key: the name of a variable, never the secret itself.
fn env_name(path: &Path, table: &Table, key: &str) -> Result<Option<String>> {
    match text(path, "source", table, key)? {
        Some(name) if valid_variable_name(&name) => Ok(Some(name)),
        Some(_) => Err(fail(
            path,
            format!("[source] {key} must be the name of an environment variable, such as MY_VAR"),
        )),
        None => Ok(None),
    }
}

/// `https`, or `http` only to this machine: localhost, 127.0.0.0/8 or ::1.
pub fn endpoint_allowed(url: &str) -> bool {
    if let Some(rest) = url.strip_prefix("https://") {
        return !rest.is_empty();
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::read::parse;
    use crate::error::Error;

    fn refused(text: &str) -> String {
        match parse(Path::new("basamento.toml"), text) {
            Err(Error::Config { message, .. }) => message,
            other => panic!("expected a config error, got {other:?}"),
        }
    }

    fn source_of(text: &str) -> crate::config::Source {
        parse(Path::new("basamento.toml"), text)
            .expect("valid")
            .base
            .source
    }

    #[test]
    fn s3_takes_its_bucket_and_the_names_of_its_variables() {
        let text = "[source]\ntype = \"s3\"\nbucket = \"docs\"\naccess_key_env = \"MY_KEY\"\n";
        let source = source_of(text);
        assert!(!source.watch);
        assert_eq!(
            source.remote,
            Some(Remote::S3 {
                bucket: "docs".to_owned(),
                prefix: None,
                region: None,
                endpoint: None,
                access_key_env: Some("MY_KEY".to_owned()),
                secret_key_env: None,
                session_token_env: None,
            })
        );
    }

    #[test]
    fn a_remote_without_its_required_key_names_it() {
        assert!(refused("[source]\ntype = \"s3\"\n").contains("bucket is required"));
        assert!(refused("[source]\ntype = \"azblob\"\naccount = \"a\"\n")
            .contains("container is required"));
        assert!(refused("[source]\ntype = \"gdrive\"\n").contains("folder is required"));
    }

    #[test]
    fn watch_on_a_remote_source_is_an_error() {
        let text = "[source]\ntype = \"gdrive\"\nfolder = \"f\"\nwatch = true\n";
        assert!(refused(text).contains("watching is local only"));
        let text = "[source]\ntype = \"gdrive\"\nfolder = \"f\"\nwatch = false\n";
        assert!(parse(Path::new("basamento.toml"), text).is_ok());
    }

    #[test]
    fn a_remote_key_under_local_or_another_type_is_unknown() {
        assert!(
            refused("[source]\ntype = \"local\"\nbucket = \"b\"\n").contains("unknown key bucket")
        );
        assert!(
            refused("[source]\ntype = \"gdrive\"\nfolder = \"f\"\nbucket = \"b\"\n")
                .contains("unknown key bucket")
        );
    }

    #[test]
    fn a_secret_value_is_refused_in_the_file() {
        let text =
            "[source]\ntype = \"azblob\"\naccount = \"a\"\ncontainer = \"c\"\ntoken = \"x\"\n";
        assert!(refused(text).contains("would hold a secret"));
    }

    #[test]
    fn an_env_key_must_name_a_variable() {
        let text =
            "[source]\ntype = \"gdrive\"\nfolder = \"f\"\naccess_token_env = \"not a name\"\n";
        assert!(refused(text).contains("name of an environment variable"));
    }

    #[test]
    fn endpoint_is_https_or_plain_http_only_on_this_machine() {
        assert!(endpoint_allowed("https://r2.example.com"));
        assert!(endpoint_allowed("http://localhost:9000"));
        assert!(endpoint_allowed("http://127.0.0.1:9000/x"));
        assert!(endpoint_allowed("http://127.9.9.9"));
        assert!(endpoint_allowed("http://[::1]:9000"));
        assert!(!endpoint_allowed("http://example.com"));
        assert!(!endpoint_allowed("http://127.evil.example"));
        assert!(!endpoint_allowed("ftp://localhost"));
        let text = "[source]\ntype = \"s3\"\nbucket = \"b\"\nendpoint = \"http://example.com\"\n";
        assert!(refused(text).contains("endpoint must be https"));
    }

    #[test]
    fn azblob_takes_an_emulator_endpoint_with_its_account_path() {
        let text =
            "[source]\ntype = \"azblob\"\naccount = \"devstoreaccount1\"\ncontainer = \"c\"\n\
                    endpoint = \"http://127.0.0.1:10000/devstoreaccount1\"\n";
        match source_of(text).remote {
            Some(Remote::Azblob { endpoint, .. }) => {
                assert_eq!(
                    endpoint.as_deref(),
                    Some("http://127.0.0.1:10000/devstoreaccount1")
                );
            }
            other => panic!("expected an azblob remote, got {other:?}"),
        }
    }

    #[test]
    fn azblob_refuses_a_plain_http_endpoint_off_this_machine() {
        let text = "[source]\ntype = \"azblob\"\naccount = \"a\"\ncontainer = \"c\"\n\
                    endpoint = \"http://example.com\"\n";
        assert!(refused(text).contains("endpoint must be https"));
    }
}
