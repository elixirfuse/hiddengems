//! The search model as `hgem` configures it: options from `HG_*` variables. For `hgem serve`,
//! which holds the index itself; the other commands go through [`hiddengems::Engine`].

use hiddengems_core::config::Config;
use hiddengems_core::error::Result;

pub use hiddengems::embedder::Embedder;

/// Resolves the configured embedding provider. `offline` is the `--offline` flag.
pub async fn build(config: &Config, offline: bool) -> Result<Embedder> {
    let config = crate::commands::with_offline(config, offline);
    hiddengems::embedder::build(&config, &crate::commands::engine_options()).await
}
