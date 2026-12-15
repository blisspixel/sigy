//! Validated per-client identifiers for concurrent CLI, TUI, and native desktop clients.

use std::fmt;

use sigy_service::{Error, Result, control::validate_client_id};

/// Surface role label encoded into generated client identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientRole {
    Cli,
    Tui,
    Desktop,
    Mcp,
}

impl ClientRole {
    /// Short ASCII prefix used in generated client identifiers.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Tui => "tui",
            Self::Desktop => "desktop",
            Self::Mcp => "mcp",
        }
    }
}

/// Validated ASCII token (`1..=64` chars) identifying one concurrent client on `sigy-service`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientId(String);

impl ClientId {
    /// Validate and wrap an explicit caller-provided client identifier.
    ///
    /// # Errors
    /// Rejects empty, oversized, or non-token identifiers via `validate_client_id`.
    pub fn new(raw: impl Into<String>) -> Result<Self> {
        let value = raw.into();
        validate_client_id(&value)?;
        Ok(Self(value))
    }

    /// Generate a collision-resistant identifier tagged with role, process ID, and OS entropy.
    ///
    /// # Errors
    /// Fails closed if OS randomness is unavailable.
    pub fn generated(role: ClientRole) -> Result<Self> {
        let mut bytes = [0_u8; 6];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error::Protocol("OS randomness unavailable for client ID"))?;
        let alphabet = b"0123456789abcdef";
        let mut hex = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            hex.push(char::from(alphabet[usize::from(byte >> 4)]));
            hex.push(char::from(alphabet[usize::from(byte & 0x0f)]));
        }
        Self::new(format!("{}-{}-{hex}", role.prefix(), std::process::id()))
    }

    /// Borrow the validated client identifier token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_id_validates_explicit_and_generated_tokens() -> Result<()> {
        let cli = ClientId::generated(ClientRole::Cli)?;
        let tui = ClientId::generated(ClientRole::Tui)?;
        let desktop = ClientId::generated(ClientRole::Desktop)?;
        let mcp = ClientId::generated(ClientRole::Mcp)?;
        assert!(cli.as_str().starts_with("cli-"));
        assert!(tui.as_str().starts_with("tui-"));
        assert!(desktop.as_str().starts_with("desktop-"));
        assert!(mcp.as_str().starts_with("mcp-"));
        assert_ne!(cli, tui);
        assert_eq!(format!("{desktop}"), desktop.as_str());

        assert!(ClientId::new("").is_err());
        assert!(ClientId::new("bad space").is_err());
        assert!(ClientId::new("a".repeat(65)).is_err());
        Ok(())
    }
}
