//! Settings of `llama-server`, which `hgem` used before it ran answer models itself. A file
//! that still has them is refused with the way out, not with "unknown field": answers would
//! otherwise silently come from another model than the one the user chose.

use std::path::Path;

use crate::error::{Error, Result};

const PROVIDER: &str = "llama-server";
const PROVIDER_KEYS: [&str; 2] = ["generation_provider", "providers.chain.generation"];
const KEYS: [&str; 2] = [
    "providers.local_llama.server_url",
    "providers.local_llama.server_binary",
];

/// The settings of `table` that have to go.
pub(super) fn found(table: &toml::Table) -> Vec<&'static str> {
    let value = |key: &str| {
        let (first, rest) = key.split_once('.').unwrap_or((key, ""));
        let parts = rest.split('.').filter(|part| !part.is_empty());
        parts.fold(table.get(first), |value, part| value?.get(part))
    };
    let names_it = |key: &&str| match value(key) {
        Some(toml::Value::String(name)) => is_retired(name),
        Some(toml::Value::Array(names)) => names
            .iter()
            .filter_map(|name| name.as_str())
            .any(is_retired),
        _ => false,
    };
    let providers = PROVIDER_KEYS.into_iter().filter(names_it);
    let keys = KEYS.into_iter().filter(|key| value(key).is_some());
    providers.chain(keys).collect()
}

/// Refuses a settings file that has any.
pub(super) fn reject(table: &toml::Table, path: &Path) -> Result<()> {
    let found = found(table);
    if found.is_empty() {
        return Ok(());
    }
    let commands: Vec<String> = found
        .iter()
        .map(|key| format!("`hgem config unset {key}`"))
        .collect();
    let message = format!(
        "{} Take out the old settings with {}",
        advice(),
        commands.join(", ")
    );
    Err(Error::config(path.display().to_string(), message))
}

/// The same for a provider name from any layer, such as `HG_GENERATION_PROVIDER`.
pub(super) fn check_provider(key: &str, name: &str) -> Result<()> {
    if is_retired(name) {
        return Err(Error::config(key, advice()));
    }
    Ok(())
}

fn is_retired(name: &str) -> bool {
    name.trim() == PROVIDER
}

fn advice() -> String {
    format!(
        "`{PROVIDER}` is not supported any more. Use `local-llama`, which runs the model \
         inside this program, or for a server of your own `external` with its address in \
         `providers.external_answers.base_url`."
    )
}
