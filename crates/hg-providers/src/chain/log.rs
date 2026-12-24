//! Warnings from the chain and the generators.

pub(crate) fn warn(message: &str) {
    tracing::warn!("{message}");
}
