//! API keys in the OS keyring (IDX-14, feature `keyring`), never in `hiddengems.toml`
//! (roadmap §4 "Secrets").
//!
//! For the cloud providers the `HG_*` variable comes first and the keyring second. For the
//! user's own servers it is the other way round: the app saves their keys here.

/// The keyring service name hiddengems stores its secrets under.
pub const SERVICE: &str = "hiddengems";

/// Looks an API key up in the OS keyring. `Ok(None)` when the entry does not exist or
/// the platform has no keyring; a real keyring failure surfaces as `Err` so callers can
/// log it. Only compiled under the `keyring` feature.
pub fn lookup(account: &str) -> std::result::Result<Option<String>, keyring::Error> {
    let entry = keyring::Entry::new(SERVICE, account)?;
    match entry.get_password() {
        Ok(password) => Ok((!password.is_empty()).then_some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Where the key for the server at `root` ([`api_root`]) is kept. The address is part of the
/// name, so a key never goes to another server when the settings change.
///
/// [`api_root`]: hiddengems_core::config::api_root
pub fn server_account(root: &str) -> String {
    format!("server {root}")
}

/// Saves `secret`, or deletes the entry with `None`. Deleting what is not there is fine.
pub fn save(account: &str, secret: Option<&str>) -> std::result::Result<(), keyring::Error> {
    let entry = keyring::Entry::new(SERVICE, account)?;
    match secret.filter(|s| !s.is_empty()) {
        Some(secret) => entry.set_password(secret),
        None => match entry.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            deleted => deleted,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_name_is_namespaced_and_lookup_reports_missing_entries_as_none() {
        assert_eq!(SERVICE, "hiddengems");
        // Only Linux can be without a keyring service, as on a build server.
        match lookup(&format!("hg-test-{}", std::process::id())) {
            Err(error) if cfg!(target_os = "linux") => eprintln!("no keyring: {error}"),
            found => assert_eq!(found.unwrap(), None),
        }
    }

    /// Writes an entry of its own to the real keyring and deletes it.
    #[test]
    #[ignore = "changes the system keyring"]
    fn a_secret_is_saved_replaced_and_deleted() {
        let account = server_account(&format!("http://test-{}.invalid/v1", std::process::id()));
        for secret in ["one", "two"] {
            save(&account, Some(secret)).unwrap();
            assert_eq!(lookup(&account).unwrap().as_deref(), Some(secret));
        }
        save(&account, None).unwrap();
        assert_eq!(lookup(&account).unwrap(), None);
        save(&account, None).unwrap();
    }
}
