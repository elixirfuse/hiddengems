//! The JSON repair pass (IDX-13): fixes the common ways a model breaks
//! structured output before the output reaches `serde_json`.
//!
//! It works without a second model call, for which [`crate::rag::prompts::repair`] has the
//! prompt. Handled breakage:
//!
//! - markdown fences (` ```json ... ``` `) and prose wrapped around the payload,
//! - trailing commas before `}` / `]`,
//! - single-quoted strings and keys (Python-style, including `\'`),
//! - unquoted object keys,
//! - Python bare literals `True` / `False` / `None`,
//! - truncated output (string / object / array cut off mid-token, dangling separator).
//!
//! [`repair`] returns a string only when it parses as JSON; anything it cannot fix is a
//! loud [`Error::Provider`], never silently-garbled data (the IDX-2 rule generalized).
//! Pure functions, no clock, no network.

use crate::error::{Error, ProviderError, Result};

/// Repairs `input` into a valid JSON document. Returns the (possibly original) string
/// that parses.
pub fn repair(input: &str) -> Result<String> {
    let trimmed = input.trim();
    let fenced = strip_fences(trimmed);
    let extracted = extract_payload(&fenced);
    // Cheap wins first: the text may already be valid, or become valid once fences and
    // surrounding prose are gone.
    for candidate in [
        trimmed,
        fenced.as_str(),
        extracted.unwrap_or(fenced.as_str()),
    ] {
        if parses(candidate) {
            return Ok(candidate.to_owned());
        }
    }
    let base = extracted.unwrap_or(fenced.as_str());
    let mut fixed = fix(base);
    if !parses(&fixed) && base != fenced.as_str() {
        fixed = fix(fenced.as_str());
    }
    if parses(&fixed) {
        return Ok(fixed);
    }
    Err(Error::Provider(ProviderError::new(
        "generation",
        format!("unrepairable JSON output: {}", preview(input)),
    )))
}

/// [`repair`] plus the parse: the repaired document as a `serde_json` value.
pub fn repair_parse(input: &str) -> Result<serde_json::Value> {
    let repaired = repair(input)?;
    serde_json::from_str(&repaired).map_err(|error| {
        Error::Provider(ProviderError::new(
            "generation",
            format!("repaired JSON does not parse: {error}"),
        ))
    })
}

fn parses(candidate: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(candidate).is_ok()
}

fn preview(input: &str) -> String {
    const LIMIT: usize = 120;
    let mut text: String = input.chars().take(LIMIT).collect();
    if input.chars().count() > LIMIT {
        text.push('…');
    }
    text
}

/// Removes a leading markdown fence (with optional language tag) and a trailing fence
/// that sits on its own line. A fence that is *content* (e.g. inside a JSON string)
/// stays: only a fence at the very start / a standalone fence line is stripped.
fn strip_fences(input: &str) -> String {
    let mut body = input.trim_start();
    for fence in ["```", "~~~"] {
        if let Some(after) = body.strip_prefix(fence) {
            body = match after.find('\n') {
                // Skip the language tag (`​```json`) up to the newline; a fence with no
                // newline leaves its content (one-line fenced output).
                Some(pos) => &after[pos + 1..],
                None => after,
            };
            break;
        }
    }
    if let Some(line_start) = body.rfind('\n') {
        let last_line = body[line_start + 1..].trim();
        if last_line == "```" || last_line == "~~~" {
            body = &body[..line_start];
        }
    }
    body.trim().to_owned()
}

/// Cuts prose around the JSON payload: from its opening bracket to the matching one.
/// A payload that never closes was truncated and keeps everything received.
///
/// An array has to stand on lines of its own, because `[2]` inside a sentence is a
/// citation and must not become the answer.
fn extract_payload(text: &str) -> Option<&str> {
    text.match_indices(['{', '[']).find_map(|(start, opener)| {
        let payload = &text[start..];
        let end = payload_end(payload);
        if opener == "[" {
            let before = text[..start].rsplit('\n').next().unwrap_or_default();
            let after = end.map_or("", |end| &payload[end..]);
            let after = after.split('\n').next().unwrap_or_default();
            if !before.trim().is_empty() || !after.trim().is_empty() {
                return None;
            }
        }
        Some(end.map_or(payload, |end| &payload[..end]))
    })
}

/// Offset just past the bracket that closes the one `payload` starts with. Brackets in
/// strings do not count; `None` when the payload never closes.
fn payload_end(payload: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    // An apostrophe opens a string only where a value or key can start.
    let mut last = '\0';
    let mut chars = payload.char_indices();
    while let Some((at, c)) = chars.next() {
        if let Some(open) = quote {
            if c == '\\' {
                chars.next();
            } else if c == open {
                quote = None;
            }
            continue;
        }
        match c {
            '"' => quote = Some(c),
            '\'' if matches!(last, '{' | '[' | ',' | ':') => quote = Some(c),
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
        if !c.is_whitespace() {
            last = c;
        }
    }
    None
}

/// The repair state machine: normalizes quotes, keys, literals and separators, and
/// closes whatever truncation left open. Idempotent on valid JSON.
fn fix(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    // Open containers, innermost last, so truncation can append the missing closers.
    let mut stack: Vec<u8> = Vec::new();
    // The quote character of the string being copied (`"` or `'`), if inside one.
    let mut quote: Option<char> = None;
    // The last meaningful (non-whitespace) character emitted outside a string, and the
    // value it had right before the current string opened. Truncation repair needs
    // both: a string that opened right after `{` or `,` inside an object is a
    // *truncated key* (completed with `": null"`), a dangling `:` needs a `null` value.
    let mut last_meaningful: Option<char> = None;
    let mut string_preceded_by: Option<char> = None;
    // Offset in `out` of the last comma emitted outside a string; cleared by any
    // content after it. A container closer (or the end of a truncated document)
    // truncates back to it, which is the trailing-comma repair.
    let mut trailing_comma: Option<usize> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if let Some(open) = quote {
            match c {
                // Escape sequences are copied verbatim, except \' which JSON never
                // escapes (Python's apostrophe escape). A dangling backslash at the
                // truncation point is dropped so the closing quote below terminates.
                '\\' => match chars.next() {
                    Some('\'') => out.push('\''),
                    Some(next) => {
                        out.push('\\');
                        out.push(next);
                    }
                    None => {}
                },
                c if c == open => {
                    out.push('"');
                    quote = None;
                }
                // A double quote inside a single-quoted string must be escaped in JSON.
                '"' => {
                    out.push('\\');
                    out.push('"');
                }
                c => out.push(c),
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                string_preceded_by = last_meaningful;
                quote = Some(c);
                out.push('"');
                last_meaningful = Some('"');
                trailing_comma = None;
            }
            '{' => {
                stack.push(b'{');
                out.push('{');
                last_meaningful = Some('{');
                trailing_comma = None;
            }
            '[' => {
                stack.push(b'[');
                out.push('[');
                last_meaningful = Some('[');
                trailing_comma = None;
            }
            '}' | ']' => {
                if let Some(pos) = trailing_comma.take() {
                    out.truncate(pos);
                }
                stack.pop(); // stray closers are dropped from the stack, not the output
                out.push(c);
                last_meaningful = Some(c);
            }
            ',' => {
                out.push(',');
                last_meaningful = Some(',');
                trailing_comma = Some(out.len() - 1);
            }
            c if c.is_whitespace() => out.push(c),
            c if is_ident_start(c) => {
                let mut word = String::new();
                word.push(c);
                while let Some(&next) = chars.peek() {
                    if is_ident_char(next) {
                        word.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let mut gap = String::new();
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() {
                        gap.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if chars.peek() == Some(&':') {
                    // Bare object key: quote it and let the ':' pass through.
                    out.push('"');
                    out.push_str(&word);
                    out.push('"');
                    last_meaningful = Some('"');
                    trailing_comma = None;
                    out.push_str(&gap);
                } else {
                    // Python bare literals; anything else (numbers, junk) passes as-is.
                    out.push_str(match word.as_str() {
                        "True" => "true",
                        "False" => "false",
                        "None" => "null",
                        other => other,
                    });
                    last_meaningful = word.chars().last();
                    trailing_comma = None;
                    out.push_str(&gap);
                }
            }
            c => {
                out.push(c);
                last_meaningful = Some(c);
                trailing_comma = None;
            }
        }
    }

    if quote.is_some() {
        // Truncated mid-string: terminate it. A string that opened in key position
        // (right after `{` or `,` inside an object) was a truncated key.
        out.push('"');
        if stack.last() == Some(&b'{') && matches!(string_preceded_by, Some('{') | Some(',')) {
            out.push_str(": null");
        }
    } else if last_meaningful == Some(':') {
        // Truncated right after a separator colon: `{"a": ` needs its value.
        out.push_str("null");
    }
    if let Some(pos) = trailing_comma.take() {
        // Truncated right after a separator: `[1, 2,` loses the comma before closing.
        out.truncate(pos);
    }
    for open in stack.iter().rev() {
        out.push(if *open == b'{' { '}' } else { ']' });
    }
    out
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || c == '-'
}

#[cfg(test)]
mod tests;
