//! The connection address: how it is read, whether it may go without TLS, and how it is shown.
//!
//! This machine (a host of `localhost`, an address in 127.0.0.0/8 or `::1`, or a Unix socket,
//! read from the text of the address without resolving names) uses no TLS unless the address
//! asks for `sslmode=require`. Any other host always uses TLS with the system certificates
//! checked; an `sslmode` in the address cannot lower that.

use std::net::IpAddr;

use postgres::config::{Host, SslMode};

/// How a connection is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// No TLS: only on this machine, unless the address asks for TLS.
    Plain,
    /// TLS with the system certificates checked.
    Tls,
}

/// Reads a connection address. The error never repeats the text it was given.
pub fn parse(url: &str) -> Result<postgres::Config, String> {
    url.parse::<postgres::Config>().map_err(|_| {
        "the address in that variable is not a valid Postgres connection address".to_owned()
    })
}

/// Whether the address points at this machine, judged from its text only.
#[must_use]
pub fn is_local(config: &postgres::Config) -> bool {
    let hosts = config.get_hosts();
    let hosts_local = hosts.is_empty() || hosts.iter().all(is_local_host);
    let addresses_local = config.get_hostaddrs().iter().all(IpAddr::is_loopback);
    hosts_local && addresses_local
}

fn is_local_host(host: &Host) -> bool {
    match host {
        // Unix sockets exist only on Unix.
        #[cfg(unix)]
        Host::Unix(_) => true,
        Host::Tcp(name) => {
            name.eq_ignore_ascii_case("localhost")
                || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
    }
}

/// Decides how the connection is secured, and sets the address to require TLS when it is used.
///
/// On a remote host `sslmode=disable` is refused; any other value leaves TLS on, and the
/// address is set to require it, so a server that refuses TLS fails the connection instead of
/// falling back to plain text.
pub fn prepare(config: &mut postgres::Config) -> Result<Transport, String> {
    let local = is_local(config);
    let mode = config.get_ssl_mode();
    if local {
        return Ok(if mode == SslMode::Require {
            Transport::Tls
        } else {
            Transport::Plain
        });
    }
    if mode == SslMode::Disable {
        return Err(
            "the address turns TLS off (sslmode=disable), and a server that is not this machine always uses TLS"
                .to_owned(),
        );
    }
    config.ssl_mode(SslMode::Require);
    Ok(Transport::Tls)
}

/// The address as it may be shown: host, port and database. Never the user, the password or
/// the query options.
#[must_use]
pub fn describe(config: &postgres::Config) -> String {
    let host = match config.get_hosts().first() {
        Some(Host::Tcp(name)) => name.clone(),
        #[cfg(unix)]
        Some(Host::Unix(_)) => "local socket".to_owned(),
        None => "local socket".to_owned(),
    };
    let port = config.get_ports().first().copied().unwrap_or(5432);
    let database = config.get_dbname().unwrap_or("(default database)");
    format!("{host}:{port}/{database}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> postgres::Config {
        parse(url).expect("a valid address")
    }

    #[test]
    fn this_machine_is_recognised_from_the_text_of_the_address() {
        assert!(is_local(&config("host=localhost user=u dbname=d")));
        assert!(is_local(&config("postgres://u@127.0.0.2:5432/d")));
        assert!(is_local(&config("postgres://u@[::1]/d")));
        assert!(is_local(&config("host=/var/run/postgresql dbname=d")));
        assert!(!is_local(&config("postgres://u@db.example.com/d")));
        assert!(!is_local(&config("postgres://u@10.0.0.4/d")));
    }

    #[test]
    fn this_machine_uses_no_tls_unless_the_address_asks() {
        let mut plain = config("postgres://u@localhost/d");
        assert_eq!(prepare(&mut plain), Ok(Transport::Plain));
        let mut asked = config("postgres://u@localhost/d?sslmode=require");
        assert_eq!(prepare(&mut asked), Ok(Transport::Tls));
    }

    #[test]
    fn a_remote_host_always_uses_tls_and_sslmode_cannot_lower_it() {
        let mut remote = config("postgres://u@db.example.com/d");
        assert_eq!(prepare(&mut remote), Ok(Transport::Tls));
        assert_eq!(remote.get_ssl_mode(), SslMode::Require);
        let mut off = config("postgres://u@db.example.com/d?sslmode=disable");
        assert!(prepare(&mut off).is_err());
    }

    #[test]
    fn the_address_is_shown_as_host_port_and_database_only() {
        let secret = "s3cret-pass";
        let text = format!("postgres://reader:{secret}@db.example.com:6543/lab?sslmode=require");
        let shown = describe(&config(&text));
        assert_eq!(shown, "db.example.com:6543/lab");
        assert!(!shown.contains(secret));
        assert!(!shown.contains("reader"));
    }

    #[test]
    fn a_bad_address_is_refused_without_repeating_it() {
        let text = "postgres://reader:s3cret@[bad";
        let message = parse(text).expect_err("refused");
        assert!(!message.contains("s3cret"));
        assert!(!message.contains(text));
    }

    #[test]
    fn a_socket_connection_is_shown_as_the_local_socket() {
        let shown = describe(&config(
            "postgres://basamento@/basamento?host=/var/run/postgresql",
        ));
        assert!(shown.starts_with("local socket:"), "{shown}");
        assert!(!shown.contains("basamento@"), "{shown}");
    }
}
