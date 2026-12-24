//! ics extraction (IDX-12): a small hand-rolled RFC-5545 walker (no `ical` crate —
//! fewer deps, and the format's text layer is simple). Line unfolding, a component
//! stack (VALARM/Todo subtrees stay out), property split with the common text escapes,
//! and one block per VEVENT: summary, start/end, location, description. The calendar
//! name (`X-WR-CALNAME`) or the first event `SUMMARY` becomes the title. Input that is
//! not a calendar refuses as `Unsupported`; broken component nesting is `Malformed`.

use super::malformed;
use crate::contract::ParsedDocument;
use crate::error::{Error, ParseErrorKind, Result};
use crate::parse::decode;

/// Parses an iCalendar file.
pub(super) fn parse(bytes: &[u8], name: &str) -> Result<ParsedDocument> {
    // Unfold first: writers fold by byte count, even in the middle of a character.
    let unfolded = unfold(bytes);
    let unfolded = decode::text(&unfolded, name)?;
    let lines = unfolded.lines().map(|line| line.trim_end_matches('\r'));
    // The first meaningful line must open a calendar, and that calendar must close
    // (review finding 13: a bare SUMMARY line used to parse as an empty calendar
    // because any property cleared the "first" flag).
    let mut title: Option<String> = None;
    let mut first_summary: Option<String> = None;
    let mut events: Vec<String> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    let mut calendar_open = false;
    // Whether the previous property is one of `current`, so a stray line belongs to it.
    let mut in_value = false;
    // A calendar that writes its names in lower case has no other sign of a stray line.
    let mut upper_names = false;

    let mut first = true;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((property, value)) = split_property(line, in_value && upper_names) else {
            // Some writers break long text without folding it. The words belong to the
            // value before them; refusing would lose the whole calendar.
            if !first {
                if in_value && let Some((_, value)) = current.last_mut() {
                    value.push('\n');
                    value.push_str(&unescape(line));
                }
                continue;
            }
            return Err(malformed(name, format!("not a content line: `{line}`")));
        };
        in_value = false;
        match (property.as_str(), value.as_str()) {
            ("BEGIN", _) => {
                if first {
                    if value != "VCALENDAR" {
                        return Err(Error::Parse(crate::error::ParseError::new(
                            ParseErrorKind::Unsupported,
                            name,
                            format!("not an ics calendar (begins with {value})"),
                        )));
                    }
                    calendar_open = true;
                    upper_names = line.starts_with("BEGIN");
                    first = false;
                }
                stack.push(value.to_owned());
                if value == "VEVENT" {
                    current.clear();
                }
            }
            ("END", _) => {
                let closing = stack.pop();
                match closing {
                    Some(component) if component == value => {
                        if value == "VEVENT" && !current.is_empty() {
                            events.push(render(&current));
                            current.clear();
                        }
                    }
                    Some(component) => {
                        return Err(malformed(
                            name,
                            format!("END:{value} closes {component} (broken nesting)"),
                        ));
                    }
                    None => {
                        return Err(malformed(
                            name,
                            format!("END:{value} without a BEGIN (broken nesting)"),
                        ));
                    }
                }
            }
            _ => {
                if first {
                    // A property before any BEGIN:VCALENDAR — not a calendar payload.
                    return Err(Error::Parse(crate::error::ParseError::new(
                        ParseErrorKind::Unsupported,
                        name,
                        format!("not an ics calendar (begins with {property})"),
                    )));
                }
                if property == "X-WR-CALNAME" && title.is_none() {
                    title = Some(unescape(&value)).filter(|name| !name.is_empty());
                }
                // Only VEVENT-level properties are document text; VALARM triggers and
                // todo metadata are scheduling noise.
                let in_event = stack.last().map(String::as_str) == Some("VEVENT");
                let wanted = matches!(
                    property.as_str(),
                    "SUMMARY" | "DTSTART" | "DTEND" | "LOCATION" | "DESCRIPTION"
                );
                if in_event && wanted {
                    let value = unescape(&value);
                    if property == "SUMMARY" && first_summary.is_none() {
                        first_summary = value.trim().lines().next().map(str::to_owned);
                    }
                    current.push((property, value));
                    in_value = true;
                }
            }
        }
    }
    if !calendar_open {
        return Err(Error::Parse(crate::error::ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not an ics calendar (no content)",
        )));
    }
    if !stack.is_empty() {
        return Err(malformed(
            name,
            format!("calendar ends with {} unclosed component(s)", stack.len()),
        ));
    }
    Ok(ParsedDocument {
        text: events.join("\n\n"),
        images: Vec::new(),
        title: title.or(first_summary),
        meta: serde_json::json!({
            "parser": "ics",
            "events": events.len(),
        }),
    })
}

/// RFC-5545 line unfolding: a continuation line (leading space or tab) rejoins the
/// previous one, dropping the CRLF and the single whitespace character.
fn unfold(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    for line in raw.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let [b' ' | b'\t', continuation @ ..] = line {
            // Continuation: append to whatever the previous line left (or skip a
            // leading continuation, which is malformed but harmless to drop).
            if !out.is_empty() {
                out.extend_from_slice(continuation);
            }
        } else {
            if !out.is_empty() {
                out.push(b'\n');
            }
            out.extend_from_slice(line);
        }
    }
    out
}

/// Splits `NAME;PARAMS:VALUE` at the first colon outside a quoted parameter value (an
/// unbalanced quote falls back to the first colon). `None` when the name is not one.
/// While inside a property value of a calendar with upper-case names (`strict`), lines whose
/// prefix contains lowercase letters (`Note: bring laptop`, `Agenda: Q3`) or whose value
/// begins with `//` (a URL) are treated as unfolded continuation lines rather than new
/// iCalendar properties.
fn split_property(line: &str, strict: bool) -> Option<(String, String)> {
    let mut quoted = false;
    let colon = line
        .find(|char: char| {
            quoted ^= char == '"';
            char == ':' && !quoted
        })
        .or_else(|| line.find(':'))?;
    let (property, value) = (&line[..colon], &line[colon + 1..]);
    let name = property.split(';').next()?;
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    if name.is_empty() || !name.bytes().all(is_name) {
        return None;
    }
    if strict && (name.bytes().any(|b| b.is_ascii_lowercase()) || value.starts_with("//")) {
        return None;
    }
    Some((name.to_ascii_uppercase(), value.to_owned()))
}

/// The common iCalendar text escapes: `\,` `\;` `\n` `\N` `\\`.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            out.push(char);
            continue;
        }
        match chars.next() {
            Some('n') | Some('N') => out.push('\n'),
            Some(escaped @ (',' | ';' | '\\')) => out.push(escaped),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// One event block: the summary, then the labeled fields present.
fn render(event: &[(String, String)]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for (property, value) in event {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match property.as_str() {
            "SUMMARY" => lines.push(value.to_owned()),
            "DTSTART" => lines.push(format!("When: {value}")),
            "DTEND" => lines.push(format!("Until: {value}")),
            "LOCATION" => lines.push(format!("Where: {value}")),
            "DESCRIPTION" => lines.push(value.to_owned()),
            _ => {}
        }
    }
    lines.join("\n")
}
