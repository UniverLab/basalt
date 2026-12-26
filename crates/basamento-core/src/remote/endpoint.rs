//! The address and the region a cloud source starts from when `basamento.toml` leaves them out.

use std::path::PathBuf;

use super::Env;
use crate::config::CONFIG_FILE;
use crate::error::{Error, Result};

/// The blob address of the storage `account`, unless `endpoint` is given: then it is used as
/// written (an emulator's endpoint includes its account path).
#[must_use]
pub fn azblob_endpoint(account: &str, endpoint: Option<&String>) -> String {
    match endpoint {
        Some(endpoint) => endpoint.clone(),
        None => format!("https://{account}.blob.core.windows.net"),
    }
}

/// The region of an S3 source: the settings, then `AWS_REGION`, then `AWS_DEFAULT_REGION`.
/// Without any of them, an `endpoint` (an S3-compatible service) means `auto`. Otherwise the
/// region is required and is not guessed.
pub fn s3_region(region: Option<&String>, endpoint: Option<&String>, env: Env) -> Result<String> {
    if let Some(region) = region {
        return Ok(region.clone());
    }
    if let Some(region) = env("AWS_REGION").or_else(|| env("AWS_DEFAULT_REGION")) {
        return Ok(region);
    }
    if endpoint.is_some() {
        return Ok("auto".to_owned());
    }
    Err(Error::Config {
        path: PathBuf::from(CONFIG_FILE),
        message:
            "[source] region is required without endpoint: set region in [source] or AWS_REGION"
                .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    fn aws(name: &str) -> Option<String> {
        (name == "AWS_REGION").then(|| "eu-west-1".to_owned())
    }

    fn default_region(name: &str) -> Option<String> {
        (name == "AWS_DEFAULT_REGION").then(|| "ap-south-1".to_owned())
    }

    #[test]
    fn azblob_without_endpoint_is_the_blob_address_of_the_account() {
        assert_eq!(
            azblob_endpoint("acc", None),
            "https://acc.blob.core.windows.net"
        );
    }

    #[test]
    fn azblob_endpoint_is_used_as_written() {
        let emulator = "http://127.0.0.1:10000/devstoreaccount1".to_owned();
        assert_eq!(
            azblob_endpoint("devstoreaccount1", Some(&emulator)),
            emulator
        );
    }

    #[test]
    fn settings_region_beats_the_environment() {
        let set = "us-west-2".to_owned();
        assert_eq!(s3_region(Some(&set), None, &aws).unwrap(), "us-west-2");
    }

    #[test]
    fn region_comes_from_aws_region_then_aws_default_region() {
        assert_eq!(s3_region(None, None, &aws).unwrap(), "eu-west-1");
        assert_eq!(
            s3_region(None, None, &default_region).unwrap(),
            "ap-south-1"
        );
    }

    #[test]
    fn an_endpoint_without_a_region_means_auto() {
        let endpoint = "https://r2.example.com".to_owned();
        assert_eq!(s3_region(None, Some(&endpoint), &none).unwrap(), "auto");
    }

    #[test]
    fn no_region_and_no_endpoint_names_aws_region() {
        let err = s3_region(None, None, &none).expect_err("nothing gives a region");
        let text = err.to_string();
        assert!(text.contains("AWS_REGION"), "{text}");
    }
}
