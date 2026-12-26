//! The configuration to paste into a client so that it starts `basamento mcp`. Basamento
//! prints it and writes no file of the client's.

use std::str::FromStr;

/// The clients that `mcp --config` knows the format of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Claude,
    Codex,
    Gemini,
    Generic,
}

impl FromStr for Client {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        match text {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "gemini" => Ok(Self::Gemini),
            "generic" => Ok(Self::Generic),
            other => Err(format!(
                "{other} is not a client; use claude, codex, gemini or generic"
            )),
        }
    }
}

const JSON_BLOCK: &str = r#"{
  "mcpServers": {
    "basamento": {
      "command": "basamento",
      "args": ["mcp"]
    }
  }
}"#;

/// The text to paste for `client`: a command or a block, with one line saying where it goes.
#[must_use]
pub fn config_text(client: Client) -> String {
    match client {
        Client::Claude => "Claude Code: run this once, in any folder.\n\nclaude mcp add basamento -- basamento mcp\n".to_owned(),
        Client::Codex => "Codex: add this to ~/.codex/config.toml.\n\n[mcp_servers.basamento]\ncommand = \"basamento\"\nargs = [\"mcp\"]\n".to_owned(),
        Client::Gemini => format!("Gemini CLI: add this to ~/.gemini/settings.json.\n\n{JSON_BLOCK}\n"),
        Client::Generic => format!("Any other MCP client: add this to its list of MCP servers.\n\n{JSON_BLOCK}\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_client_gets_its_own_format_for_the_same_server() {
        assert!(config_text(Client::Claude).contains("claude mcp add basamento -- basamento mcp"));
        assert!(config_text(Client::Codex).contains("[mcp_servers.basamento]"));
        assert!(config_text(Client::Codex).contains("args = [\"mcp\"]"));
        for client in [Client::Gemini, Client::Generic] {
            let text = config_text(client);
            assert!(text.contains("\"mcpServers\""), "{text}");
            assert!(text.contains("\"args\": [\"mcp\"]"), "{text}");
        }
    }

    #[test]
    fn client_names_are_read_and_others_refused() {
        assert_eq!("codex".parse::<Client>(), Ok(Client::Codex));
        assert!("cursor".parse::<Client>().is_err());
    }
}
