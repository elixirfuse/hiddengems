//! How a generation stream ended, shared by the SSE providers: which endings are an
//! answer, and which stream failures another attempt could fix.

use hiddengems_core::error::ProviderError;

use crate::chain::log;

/// What a provider's finish reason says about the text that came before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ending {
    /// The model stopped by itself.
    Complete,
    /// Cut short (token limit, or an ending the provider does not explain).
    Truncated,
    /// Withheld by a content filter.
    Blocked,
}

/// Judges a stream that completed. Permanent errors: asking again gets the same refusal,
/// or spends the same token budget on nothing. `reason` is `None` when the provider sent
/// none (some OpenAI-compatible servers), which counts as complete. Returns whether the text
/// was cut short.
pub(super) fn check(
    provider: &str,
    reason: Option<&str>,
    ending: fn(&str) -> Ending,
    text: &str,
) -> Result<bool, ProviderError> {
    let named = reason.unwrap_or("none given");
    let ending = reason.map_or(Ending::Complete, ending);
    if ending == Ending::Blocked {
        return Err(blocked(provider, "the answer", named));
    }
    if text.trim().is_empty() {
        return Err(ProviderError::new(
            provider,
            format!("empty answer (finish reason: {named})"),
        ));
    }
    let truncated = ending == Ending::Truncated;
    if truncated {
        log::warn(&format!(
            "{provider} cut the answer short (finish reason: {named})"
        ));
    }
    Ok(truncated)
}

/// A content filter withheld `what`.
pub(super) fn blocked(provider: &str, what: &str, reason: &str) -> ProviderError {
    ProviderError::new(provider, format!("{what} was blocked (reason: {reason})"))
}

/// The connection ended cleanly but too early. Retryable only while nothing was emitted.
#[cfg(any(feature = "api-openai", feature = "api-gemini"))]
pub(super) fn incomplete(provider: &str, detail: &str, nothing_emitted: bool) -> ProviderError {
    let error = ProviderError::new(provider, format!("incomplete stream: {detail}"));
    if nothing_emitted {
        error.retryable()
    } else {
        error
    }
}

/// An `error` object sent inside a 200 stream. Overload and rate limits arrive this way
/// once the headers are out, so they classify like the same HTTP status would; anything
/// else (context too long, bad request) is permanent.
#[cfg(any(feature = "api-openai", feature = "api-gemini"))]
pub(super) fn stream_error(
    provider: &str,
    problem: &serde_json::Value,
    nothing_emitted: bool,
) -> ProviderError {
    let code_transient = problem["code"]
        .as_u64()
        .is_some_and(|code| code == 429 || (500..600).contains(&code))
        || matches!(
            problem["code"].as_str(),
            Some("rate_limit_exceeded" | "overloaded_error" | "server_error")
        );
    let type_transient = matches!(
        problem["type"].as_str(),
        Some("rate_limit_exceeded" | "overloaded_error" | "server_error")
    );
    let transient = code_transient || type_transient;
    let detail = crate::embed::retry::truncate(&problem.to_string(), 200);
    let error = ProviderError::new(provider, format!("stream error: {detail}"));
    if transient && nothing_emitted {
        error.retryable()
    } else {
        error
    }
}
