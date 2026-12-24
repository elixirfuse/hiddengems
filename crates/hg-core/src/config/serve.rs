//! The `[serve]` configuration section (IDX-19, tonic serve).
//!
//! TCP loopback by default, because most gRPC tools expect it, with a Unix domain socket
//! as the opt-in alternative. Local-first (invariant 11): a non-loopback bind is
//! a config error — the index holds plaintext content, and the gRPC surface is
//! plaintext. Read regardless of build features; only takes effect under the `serve`
//! feature. No `HG_*` env variables (matches the other section-scoped keys).

use std::net::IpAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The `[serve]` section.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServeConfig {
    /// TCP bind address; loopback only (validated).
    pub bind: String,
    /// TCP port (50051 is the conventional gRPC default). 0 lets the system pick a free port.
    pub port: u16,
    /// When set, serve on this Unix domain socket INSTEAD of TCP (`bind`/`port` are
    /// then unused). The parent directory is created if needed at serve time.
    pub uds_path: Option<PathBuf>,
}

/// The TCP bind default.
pub const DEFAULT_BIND: &str = "127.0.0.1";
/// The TCP port default.
pub const DEFAULT_PORT: u16 = 50051;

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_owned(),
            port: DEFAULT_PORT,
            uds_path: None,
        }
    }
}

impl ServeConfig {
    /// Structural sanity checks, independent of which layer supplied a value.
    pub fn validate(&self) -> Result<()> {
        let address: IpAddr = self
            .bind
            .trim()
            .parse()
            .map_err(|_| Error::config("serve.bind", "must be a valid IP address"))?;
        if !address.is_loopback() {
            return Err(Error::config(
                "serve.bind",
                "must be a loopback address (the gRPC surface is plaintext, local-first \
                 invariant 11); use serve.uds_path for local inter-process serving",
            ));
        }
        if let Some(path) = &self.uds_path
            && super::settings::is_blank_path(path)
        {
            return Err(Error::config("serve.uds_path", "must not be empty"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_deserialization_agree() {
        let from_empty: ServeConfig = toml::from_str("").unwrap();
        assert_eq!(from_empty, ServeConfig::default());
        assert_eq!(from_empty.bind, "127.0.0.1");
        assert_eq!(from_empty.port, 50051);
        assert_eq!(from_empty.uds_path, None);
        from_empty.validate().unwrap();
    }

    #[test]
    fn validation_names_the_offending_key() {
        let config = ServeConfig {
            bind: "0.0.0.0".into(),
            ..ServeConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "serve.bind"
        ));

        let config = ServeConfig {
            bind: "not-an-ip".into(),
            ..ServeConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "serve.bind"
        ));

        let config = ServeConfig {
            uds_path: Some(PathBuf::new()),
            ..ServeConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "serve.uds_path"
        ));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let error = toml::from_str::<ServeConfig>("[serve]\nnonsense = 1\n").unwrap_err();
        assert!(error.to_string().contains("unknown field"), "{error}");
    }

    #[test]
    fn the_section_layers_into_the_full_config() {
        let config: crate::config::Config =
            toml::from_str("[serve]\nport = 50052\nuds_path = \"/tmp/hg.sock\"\n").unwrap();
        assert_eq!(config.serve.port, 50052);
        assert_eq!(
            config.serve.uds_path.as_deref(),
            Some(std::path::Path::new("/tmp/hg.sock"))
        );
        assert_eq!(config.serve.bind, "127.0.0.1");
        config.validate().unwrap();

        let error = toml::from_str::<crate::config::Config>("[serve]\nnonsense = 1\n").unwrap_err();
        assert!(error.to_string().contains("unknown field"), "{error}");
    }
}
