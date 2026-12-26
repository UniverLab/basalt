//! Remote sources (`[source] type` = `s3`, `azblob`, `gdrive`). This module builds the operator
//! of each service from `basamento.toml` and the environment; [`source`] lists and reads through it.
//! Only read operations are used: nothing is written, moved or deleted in the source.

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
mod endpoint;
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
mod rules;
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
mod source;

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use endpoint::{azblob_endpoint, s3_region};

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use std::path::PathBuf;

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use opendal::{services, Builder, Operator};

use crate::config::Remote;
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use crate::config::CONFIG_FILE;
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use crate::error::{Error, Result};

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub use source::RemoteSource;

/// Objects larger than this are skipped before they are read.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub const MAX_OBJECT_BYTES: i64 = 64 * 1024 * 1024;

/// The variables read when `basamento.toml` names none.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const S3_ACCESS_KEY: &str = "AWS_ACCESS_KEY_ID";
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const S3_SECRET_KEY: &str = "AWS_SECRET_ACCESS_KEY";
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const S3_SESSION_TOKEN: &str = "AWS_SESSION_TOKEN";
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const AZBLOB_ACCOUNT_KEY: &str = "AZURE_STORAGE_KEY";
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const AZBLOB_SAS_TOKEN: &str = "AZURE_STORAGE_SAS_TOKEN";
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
const GDRIVE_ACCESS_TOKEN: &str = "GDRIVE_ACCESS_TOKEN";

/// Reads one variable: `None` when it is unset or empty.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The variables of the running process.
#[must_use]
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Builds the operator of `remote`, reading its credentials with `env`. Also returns the
/// secret values it read, so that [`redact`] can hide them from any message.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub fn connect(remote: &Remote, env: Env) -> Result<(Operator, Vec<String>)> {
    let mut secrets = Vec::new();
    let operator = match remote {
        Remote::S3 { .. } => s3(remote, env, &mut secrets)?,
        Remote::Azblob { .. } => azblob(remote, env, &mut secrets)?,
        Remote::Gdrive { .. } => gdrive(remote, env, &mut secrets)?,
    };
    Ok((operator, secrets))
}

/// The object key of `rel` under `prefix`, with no doubled or leading slashes.
fn key(prefix: Option<&str>, rel: &str) -> String {
    match prefix
        .map(|p| p.trim_matches('/'))
        .filter(|p| !p.is_empty())
    {
        Some(prefix) => format!("{prefix}/{rel}"),
        None => rel.to_owned(),
    }
}

/// The address of `rel` in the service of `remote`, without credentials: `s3://bucket/key`,
/// `azblob://account/container/path` or `gdrive://folder/path`. Needs no network.
#[must_use]
pub fn address(remote: &Remote, rel: &str) -> String {
    match remote {
        Remote::S3 { bucket, prefix, .. } => {
            format!("s3://{bucket}/{}", key(prefix.as_deref(), rel))
        }
        Remote::Azblob {
            account,
            container,
            prefix,
            ..
        } => format!(
            "azblob://{account}/{container}/{}",
            key(prefix.as_deref(), rel)
        ),
        Remote::Gdrive { folder, .. } => format!("gdrive://{}/{rel}", folder.trim_matches('/')),
    }
}

/// Replaces every secret in `message` with `***`, so that no credential reaches output.
#[must_use]
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
pub fn redact(message: &str, secrets: &[String]) -> String {
    secrets
        .iter()
        .filter(|secret| !secret.is_empty())
        .fold(message.to_owned(), |text, secret| {
            text.replace(secret.as_str(), "***")
        })
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn s3(remote: &Remote, env: Env, secrets: &mut Vec<String>) -> Result<Operator> {
    let Remote::S3 {
        bucket,
        prefix,
        region,
        endpoint,
        access_key_env,
        secret_key_env,
        session_token_env,
    } = remote
    else {
        return Err(internal("s3 source expected"));
    };
    let access_name = name_or(access_key_env.as_ref(), S3_ACCESS_KEY);
    let secret_name = name_or(secret_key_env.as_ref(), S3_SECRET_KEY);
    let token_name = name_or(session_token_env.as_ref(), S3_SESSION_TOKEN);
    let (Some(access), Some(secret)) = (
        optional(env, &access_name, secrets),
        optional(env, &secret_name, secrets),
    ) else {
        return Err(missing(&[access_name, secret_name]));
    };
    let mut builder = services::S3::default()
        .bucket(bucket)
        .access_key_id(&access)
        .secret_access_key(&secret);
    if let Some(root) = prefix {
        builder = builder.root(root);
    }
    builder = builder.region(&s3_region(region.as_ref(), endpoint.as_ref(), env)?);
    if let Some(endpoint) = endpoint {
        builder = builder.endpoint(endpoint);
    }
    if let Some(token) = optional(env, &token_name, secrets) {
        builder = builder.session_token(&token);
    }
    build(builder)
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn azblob(remote: &Remote, env: Env, secrets: &mut Vec<String>) -> Result<Operator> {
    let Remote::Azblob {
        account,
        container,
        endpoint,
        prefix,
        account_key_env,
        sas_token_env,
    } = remote
    else {
        return Err(internal("azblob source expected"));
    };
    let key_name = name_or(account_key_env.as_ref(), AZBLOB_ACCOUNT_KEY);
    let sas_name = name_or(sas_token_env.as_ref(), AZBLOB_SAS_TOKEN);
    let mut builder = services::Azblob::default()
        .account_name(account)
        .container(container)
        .endpoint(&azblob_endpoint(account, endpoint.as_ref()));
    if let Some(root) = prefix {
        builder = builder.root(root);
    }
    if let Some(key) = optional(env, &key_name, secrets) {
        builder = builder.account_key(&key);
    } else if let Some(sas) = optional(env, &sas_name, secrets) {
        builder = builder.sas_token(&sas);
    } else {
        return Err(missing(&[key_name, sas_name]));
    }
    build(builder)
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn gdrive(remote: &Remote, env: Env, secrets: &mut Vec<String>) -> Result<Operator> {
    let Remote::Gdrive {
        folder,
        access_token_env,
    } = remote
    else {
        return Err(internal("gdrive source expected"));
    };
    let token_name = name_or(access_token_env.as_ref(), GDRIVE_ACCESS_TOKEN);
    let token = need(env, &token_name, secrets)?;
    build(
        services::Gdrive::default()
            .root(folder)
            .access_token(&token),
    )
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn build<B: Builder>(builder: B) -> Result<Operator> {
    Operator::new(builder).map_err(|err| Error::Config {
        path: PathBuf::from(CONFIG_FILE),
        message: format!("remote source cannot start: {err}"),
    })
}

/// The variable a `*_env` setting names, or the provider's usual one.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn name_or(configured: Option<&String>, usual: &str) -> String {
    configured.map_or_else(|| usual.to_owned(), Clone::clone)
}

/// A variable that must be set; a missing one is an error that names it.
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn need(env: Env, name: &str, secrets: &mut Vec<String>) -> Result<String> {
    optional(env, name, secrets).ok_or_else(|| missing(&[name.to_owned()]))
}

/// A variable that may be unset. A value read is kept for [`redact`].
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn optional(env: Env, name: &str, secrets: &mut Vec<String>) -> Option<String> {
    let value = env(name)?;
    secrets.push(value.clone());
    Some(value)
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn missing(names: &[String]) -> Error {
    Error::Config {
        path: PathBuf::from(CONFIG_FILE),
        message: format!(
            "missing environment variable {} (the remote source reads its credentials from it)",
            names.join(" or ")
        ),
    }
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
fn internal(message: &str) -> Error {
    Error::Internal(message.to_owned())
}

#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn missing_s3_credentials_name_the_expected_variables() {
        let remote = Remote::S3 {
            bucket: "b".into(),
            prefix: None,
            region: None,
            endpoint: None,
            access_key_env: None,
            secret_key_env: Some("MY_SECRET".into()),
            session_token_env: None,
        };
        let err = connect(&remote, &none).expect_err("no credentials");
        let text = err.to_string();
        assert!(text.contains(S3_ACCESS_KEY), "{text}");
        assert!(text.contains("MY_SECRET"), "{text}");
    }

    #[test]
    fn a_configured_variable_name_is_the_one_read() {
        let remote = Remote::Gdrive {
            folder: "docs".into(),
            access_token_env: Some("TOKEN_FROM_CONFIG".into()),
        };
        let err = connect(&remote, &none).expect_err("no token");
        assert!(err.to_string().contains("TOKEN_FROM_CONFIG"));
    }

    #[test]
    fn values_read_are_returned_for_redaction_and_never_printed() {
        let remote = Remote::Gdrive {
            folder: "docs".into(),
            access_token_env: None,
        };
        let env = |name: &str| (name == GDRIVE_ACCESS_TOKEN).then(|| "s3cr3t-token".to_owned());
        let (_operator, secrets) = connect(&remote, &env).expect("token is set");
        assert_eq!(secrets, vec!["s3cr3t-token".to_owned()]);
        let shown = redact("request with s3cr3t-token failed", &secrets);
        assert_eq!(shown, "request with *** failed");
    }

    #[test]
    fn azure_needs_a_key_or_a_sas_token() {
        let remote = Remote::Azblob {
            account: "acc".into(),
            container: "c".into(),
            endpoint: None,
            prefix: None,
            account_key_env: None,
            sas_token_env: None,
        };
        let text = connect(&remote, &none)
            .expect_err("nothing set")
            .to_string();
        assert!(
            text.contains(AZBLOB_ACCOUNT_KEY) && text.contains(AZBLOB_SAS_TOKEN),
            "{text}"
        );
    }

    /// The keys every cloud test sets: the variables read for the credentials.
    fn keys(name: &str) -> Option<String> {
        match name {
            // The account key must be base64, as Azure's is: "test-key".
            AZBLOB_ACCOUNT_KEY => Some("dGVzdC1rZXk=".to_owned()),
            S3_ACCESS_KEY | S3_SECRET_KEY => Some("test-value".to_owned()),
            _ => None,
        }
    }

    fn azblob(endpoint: Option<&str>) -> Remote {
        Remote::Azblob {
            account: "account".into(),
            container: "container".into(),
            endpoint: endpoint.map(str::to_owned),
            prefix: None,
            account_key_env: None,
            sas_token_env: None,
        }
    }

    #[test]
    fn azblob_without_an_endpoint_starts_from_the_account_alone() {
        assert!(connect(&azblob(None), &keys).is_ok());
    }

    #[test]
    fn azblob_with_an_emulator_endpoint_starts() {
        let remote = azblob(Some("http://127.0.0.1:10000/devstoreaccount1"));
        assert!(connect(&remote, &keys).is_ok());
    }

    #[test]
    fn s3_with_an_endpoint_and_no_region_starts_with_auto() {
        let remote = Remote::S3 {
            bucket: "b".into(),
            prefix: None,
            region: None,
            endpoint: Some("http://127.0.0.1:9000".into()),
            access_key_env: None,
            secret_key_env: None,
            session_token_env: None,
        };
        assert!(connect(&remote, &keys).is_ok());
    }

    #[test]
    fn s3_with_neither_endpoint_nor_region_names_aws_region() {
        let remote = Remote::S3 {
            bucket: "b".into(),
            prefix: None,
            region: None,
            endpoint: None,
            access_key_env: None,
            secret_key_env: None,
            session_token_env: None,
        };
        let text = connect(&remote, &keys).expect_err("no region").to_string();
        assert!(text.contains("AWS_REGION"), "{text}");
    }

    #[test]
    fn gdrive_with_a_folder_and_a_token_starts() {
        let remote = Remote::Gdrive {
            folder: "docs".into(),
            access_token_env: None,
        };
        let env = |name: &str| (name == GDRIVE_ACCESS_TOKEN).then(|| "test-value".to_owned());
        assert!(connect(&remote, &env).is_ok());
    }
}
