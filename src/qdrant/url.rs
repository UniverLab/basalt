//! The rule for the Qdrant address: `https` anywhere, `http` only for this machine. The host is
//! read from the text of the address; names are not resolved. Errors never repeat the address.

use std::net::Ipv6Addr;

use url::{Host, Url};

/// Checks an address. The error says what is wrong, without the address itself.
pub fn check_url(text: &str) -> Result<(), String> {
    let url = Url::parse(text).map_err(|_| "is not a web address".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "must not hold a user name or password; the API key goes in api_key_env".to_owned(),
        );
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" if url.host().is_some_and(is_this_machine) => Ok(()),
        "http" => Err(
            "uses http for another machine; use https, or http only for localhost, 127.0.0.0/8 or ::1"
                .to_owned(),
        ),
        _ => Err("must start with https://, or http:// for this machine".to_owned()),
    }
}

/// Whether the host is this machine: `localhost`, an address in 127.0.0.0/8, or `::1`.
fn is_this_machine(host: Host<&str>) -> bool {
    match host {
        Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address == Ipv6Addr::LOCALHOST,
    }
}

#[cfg(test)]
mod tests {
    use super::check_url;

    #[test]
    fn https_is_accepted_anywhere_and_http_only_for_this_machine() {
        assert!(check_url("https://db.example.com:6333").is_ok());
        assert!(check_url("http://localhost:6333").is_ok());
        assert!(check_url("http://127.0.0.1:6333").is_ok());
        assert!(check_url("http://127.42.0.9").is_ok());
        assert!(check_url("http://[::1]:6333").is_ok());
        assert!(check_url("http://db.example.com:6333").is_err());
        assert!(check_url("http://10.0.0.5:6333").is_err());
        assert!(check_url("http://127.0.0.1.example.com").is_err());
    }

    #[test]
    fn other_schemes_and_user_names_are_refused_without_the_address() {
        let err = check_url("ftp://localhost").expect_err("refused");
        assert!(!err.contains("localhost"), "{err}");
        let err = check_url("https://user:s3cret@db.example.com").expect_err("refused");
        assert!(err.contains("api_key_env"), "{err}");
        assert!(!err.contains("s3cret"), "{err}");
    }
}
