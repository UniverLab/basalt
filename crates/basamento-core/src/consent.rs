//! Consent to send a collection's text to a remote embedding service.
//!
//! `.basamento/consent.json` records, per environment, the host and the model that the person
//! confirmed in `sync`. `query`, `eval` and `mcp` send only the question, and they send it
//! only to a host and model that a `sync` has confirmed. This machine needs no consent.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::embed::{fetch, remote};
use crate::error::{Error, Result};
use crate::init::INDEX_DIR;
use crate::prompt::{Answer, Prompt};
use crate::Progress;

/// File name inside the `.basamento` folder.
pub const CONSENT_FILE: &str = "consent.json";

/// Environment key used when no `--env` is given.
pub const DEFAULT_ENV: &str = "default";

/// The host and model that were confirmed for one environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Host the text is sent to.
    pub host: String,
    /// Model the text is sent to.
    pub model: String,
}

/// The key of an environment's confirmation: its name, or [`DEFAULT_ENV`] outside any.
#[must_use]
pub fn key_of(env: Option<&str>) -> &str {
    env.unwrap_or(DEFAULT_ENV)
}

/// Every confirmation of one collection, keyed by environment name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    #[serde(flatten)]
    grants: BTreeMap<String, Grant>,
}

/// Where the consent file of the `.basamento` folder `state` is.
#[must_use]
pub fn path(state: &Path) -> PathBuf {
    state.join(CONSENT_FILE)
}

impl Consent {
    /// Reads the file, or an empty record when it does not exist yet.
    pub fn load(state: &Path) -> Result<Self> {
        let file = path(state);
        match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).map_err(|err| Error::Registry {
                path: file.clone(),
                message: format!("the consent record could not be read: {err}"),
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(Error::Io {
                path: file,
                source: err,
            }),
        }
    }

    /// Writes the file, replacing the earlier one.
    pub fn save(&self, state: &Path) -> Result<()> {
        let file = path(state);
        let text =
            serde_json::to_string_pretty(self).map_err(|err| Error::Internal(err.to_string()))?;
        std::fs::write(&file, text + "\n").map_err(|err| Error::Io {
            path: file,
            source: err,
        })
    }

    /// Whether `env` has a confirmation for exactly this host and model.
    #[must_use]
    pub fn is_granted(&self, env: &str, host: &str, model: &str) -> bool {
        self.grants
            .get(env)
            .is_some_and(|grant| grant.host == host && grant.model == model)
    }

    /// Records the confirmation of `env`, replacing any earlier one.
    pub fn grant(&mut self, env: &str, host: &str, model: &str) {
        self.grants.insert(
            env.to_owned(),
            Grant {
                host: host.to_owned(),
                model: model.to_owned(),
            },
        );
    }
}

/// The host of `base_url` as the person sees it: the name and the port when one is written.
#[must_use]
pub fn host_of(base_url: &str) -> String {
    match fetch::split_address(base_url) {
        Some(address) => match address.port {
            Some(port) => format!("{}:{port}", address.host),
            None => address.host,
        },
        None => base_url.to_owned(),
    }
}

/// Estimated cost in US dollars: tokens over a million, times the price. `None` when the
/// price is not known.
#[must_use]
pub fn cost_usd(tokens: usize, price_per_million: Option<f64>) -> Option<f64> {
    price_per_million.map(|price| tokens as f64 / 1_000_000.0 * price)
}

/// The cost part of the notice: the amount with its label, or a hint that it is unknown.
#[must_use]
pub fn cost_text(tokens: usize, price_per_million: Option<f64>) -> String {
    match cost_usd(tokens, price_per_million) {
        Some(usd) => format!("cost ${usd:.4} (estimated)"),
        None => "cost unknown: set price_per_million_tokens".to_owned(),
    }
}

/// Whether a remote `host` needs the person to confirm before text is sent: it does unless
/// the address is this machine.
#[must_use]
pub fn needs_consent(base_url: &str) -> bool {
    !remote::is_this_machine(base_url)
}

/// Asks the person to confirm sending text to `host` with `model`, through `approve`. Without
/// `assume_yes`, `approve` is asked; a yes confirms. Nothing is sent without a confirmation.
///
/// # Errors
/// Fails when there is no one to ask (`approve` answers [`Answer::NoTerminal`]) or when the
/// answer is no.
pub fn confirm(
    host: &str,
    model: &str,
    assume_yes: bool,
    approve: &mut dyn FnMut(&Prompt) -> Answer,
) -> Result<()> {
    if assume_yes {
        return Ok(());
    }
    let prompt = Prompt::yes_or_no(&format!("Send this collection's text to {host} ({model})?"));
    match approve(&prompt) {
        Answer::Yes => Ok(()),
        Answer::No => Err(Error::Model(format!(
            "not confirmed: nothing was sent to {host}"
        ))),
        Answer::NoTerminal => Err(Error::Model(format!(
            "sync would send this collection's text to {host} ({model}), and there is no terminal to confirm it; run it in a terminal or pass --yes. Nothing was sent"
        ))),
    }
}

/// How much text a sync sends, in estimated tokens, and the price per million of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    /// Estimated tokens of the text.
    pub tokens: usize,
    /// Price per million tokens, if the config names one.
    pub price: Option<f64>,
}

/// What `sync` does before it sends a collection's text to a remote host. A confirmed host
/// and model is announced in one line and the sync goes on. A new or changed host or model is
/// shown with its tokens and cost, asked about (see [`confirm`]) and recorded.
///
/// # Errors
/// Fails when the person does not confirm, or when there is no terminal to ask in.
pub fn for_sync(
    root: &Path,
    env: Option<&str>,
    target: &remote::Settings,
    estimate: Estimate,
    assume_yes: bool,
    approve: &mut dyn FnMut(&Prompt) -> Answer,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let host = host_of(&target.base_url);
    let model = target.model.as_str();
    let state = root.join(INDEX_DIR);
    let key = key_of(env);
    let mut record = Consent::load(&state)?;
    let Estimate { tokens, price } = estimate;
    let cost = cost_text(tokens, price);
    if record.is_granted(key, &host, model) {
        progress(Progress::Notice {
            text: format!(
                "Sending to {host} ({model}): about {tokens} tokens (estimated), {cost}."
            ),
        });
        return Ok(());
    }
    progress(Progress::Notice {
        text: format!(
            "This sync sends the collection's text to {host} ({model}): about {tokens} tokens (estimated), {cost}."
        ),
    });
    confirm(&host, model, assume_yes, approve)?;
    record.grant(key, &host, model);
    record.save(&state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_covers_only_its_environment_host_and_model() {
        let mut consent = Consent::default();
        consent.grant(DEFAULT_ENV, "api.openai.com", "m1");
        assert!(consent.is_granted(DEFAULT_ENV, "api.openai.com", "m1"));
        assert!(
            !consent.is_granted(DEFAULT_ENV, "api.openai.com", "m2"),
            "model changed"
        );
        assert!(
            !consent.is_granted(DEFAULT_ENV, "other.example", "m1"),
            "host changed"
        );
        assert!(
            !consent.is_granted("laptop", "api.openai.com", "m1"),
            "other environment"
        );
    }

    #[test]
    fn the_record_round_trips_through_its_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut consent = Consent::default();
        consent.grant(DEFAULT_ENV, "api.openai.com", "m1");
        consent.save(dir.path()).expect("saves");
        let back = Consent::load(dir.path()).expect("loads");
        assert_eq!(back, consent);
    }

    #[test]
    fn a_missing_record_is_empty() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            Consent::load(dir.path()).expect("loads"),
            Consent::default()
        );
    }

    #[test]
    fn the_host_keeps_its_port_and_drops_the_path() {
        assert_eq!(host_of("https://api.openai.com/v1"), "api.openai.com");
        assert_eq!(host_of("http://localhost:11434"), "localhost:11434");
    }

    #[test]
    fn cost_is_tokens_over_a_million_times_the_price() {
        assert_eq!(cost_usd(500_000, Some(2.0)), Some(1.0));
        assert_eq!(cost_usd(10, None), None);
        assert_eq!(cost_text(1_000_000, Some(0.5)), "cost $0.5000 (estimated)");
        assert_eq!(
            cost_text(1, None),
            "cost unknown: set price_per_million_tokens"
        );
    }

    #[test]
    fn this_machine_needs_no_consent() {
        assert!(!needs_consent("http://localhost:11434"));
        assert!(needs_consent("https://api.openai.com/v1"));
    }

    #[test]
    fn assuming_yes_confirms_without_asking() {
        let mut asked = 0;
        let result = confirm("api.openai.com", "m", true, &mut |_| {
            asked += 1;
            Answer::No
        });
        assert!(result.is_ok());
        assert_eq!(asked, 0);
    }

    #[test]
    fn without_a_terminal_and_without_yes_nothing_is_sent() {
        let error = confirm("api.openai.com", "m", false, &mut |_| Answer::NoTerminal)
            .expect_err("refused");
        let message = error.to_string();
        assert!(message.contains("--yes"), "{message}");
        assert!(message.contains("Nothing was sent"), "{message}");
    }

    #[test]
    fn a_no_sends_nothing_and_a_yes_confirms() {
        let no = confirm("api.openai.com", "m", false, &mut |_| Answer::No);
        assert!(no.expect_err("no").to_string().contains("nothing was sent"));
        let shown = std::cell::RefCell::new(String::new());
        let yes = confirm("api.openai.com", "m", false, &mut |prompt| {
            shown.replace(prompt.text.clone());
            Answer::Yes
        });
        assert!(yes.is_ok());
        assert!(shown.borrow().ends_with("[y/N] "), "{}", shown.borrow());
    }

    #[test]
    fn each_environment_has_its_own_confirmation() {
        let mut consent = Consent::default();
        consent.grant(key_of(Some("laptop")), "api.openai.com", "m1");
        assert!(consent.is_granted(key_of(Some("laptop")), "api.openai.com", "m1"));
        assert!(!consent.is_granted(key_of(None), "api.openai.com", "m1"));
    }
}
