//! Prints the resolved settings, as TOML text or as JSON. Reading the TOML text again gives
//! the same settings back.

use serde_json::Value;

use super::{readers, Config};
use crate::error::{Error, Result};

/// The resolved settings as a `basamento.toml` text, one section per stage.
pub fn text(config: &Config) -> Result<String> {
    toml::to_string(config)
        .map_err(|err| Error::Internal(format!("settings cannot be printed: {err}")))
}

/// The resolved settings as one JSON object, with the same sections as the TOML text.
pub fn json(config: &Config) -> Result<Value> {
    let mut value = serde_json::to_value(config)
        .map_err(|err| Error::Internal(format!("settings cannot be printed: {err}")))?;
    // The reader in use is written even when the file leaves `pdf` out.
    if let Some(parse) = value.get_mut("parse").and_then(Value::as_object_mut) {
        let reader = readers::resolved_name(&config.parse);
        parse
            .entry("pdf")
            .or_insert_with(|| Value::String(reader.to_owned()));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::super::read;
    use super::*;
    use std::path::Path;

    #[test]
    fn printed_settings_read_back_to_the_same_settings() {
        let mut config = Config::default();
        config.retrieve.alpha = 0.25;
        config.embed.model = "a \"quoted\" name".to_owned();
        config.embed.api_key_env = Some("LAB_KEY".to_owned());
        let printed = text(&config).expect("printed");
        let back = read::parse(Path::new("basamento.toml"), &printed).expect("reads back");
        assert_eq!(back.base, config);
    }

    #[test]
    fn json_carries_every_section() {
        let value = json(&Config::default()).expect("json");
        for section in [
            "source", "parse", "chunk", "embed", "store", "retrieve", "eval",
        ] {
            assert!(value.get(section).is_some(), "missing {section}");
        }
        assert_eq!(value["retrieve"]["top_k"], 5);
    }
}
