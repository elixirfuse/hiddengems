//! Hand-rolled `text/event-stream` parsing shared by the streaming generation providers
//! (IDX-14). Both OpenAI's `/v1/chat/completions` (SSE) and Gemini's
//! `streamGenerateContent?alt=sse` frame each JSON payload as `data: <line>`, so a
//! line-oriented scanner over the byte chunks is enough — no `eventsource-stream`
//! dependency (same call the IDX-5 embedders made for plain JSON).

/// Maximum bytes allowed for a single SSE line before `\n` (4 MiB).
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Incremental server-sent-event decoder: feed it raw body chunks, pull complete
/// `data:` events out. Consecutive `data:` lines are joined with `\n` and emitted on a
/// blank line (or flushed at EOF via [`Self::finish`]).
#[derive(Debug, Default)]
pub(crate) struct SseParser {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseParser {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends a raw HTTP body chunk, refusing unbounded lines without `\n`.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > MAX_LINE_BYTES && !self.buffer.contains(&b'\n') {
            self.buffer.clear();
            return Err("SSE line exceeded maximum allowed size");
        }
        Ok(())
    }

    /// Next complete `data:` event payload, if one is ready. Returns `None` while more
    /// bytes are needed.
    pub(crate) fn next_data(&mut self) -> Option<String> {
        loop {
            let line_end = self.buffer.iter().position(|byte| *byte == b'\n')?;
            // Draining the scanned line keeps the buffer bounded even for garbage input.
            let line: Vec<u8> = self.buffer.drain(..=line_end).collect();
            let mut line = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    return Some(std::mem::take(&mut self.data_lines).join("\n"));
                }
                continue;
            }
            if let Some(payload) = line.strip_prefix("data:") {
                self.data_lines
                    .push(payload.strip_prefix(' ').unwrap_or(payload).to_owned());
            }
            // Not a data line: scan the next one.
        }
    }

    /// Flushes any trailing unterminated `data:` line or pending event at clean EOF.
    pub(crate) fn finish(&mut self) -> Option<String> {
        if !self.buffer.is_empty() {
            let mut line = String::from_utf8_lossy(&std::mem::take(&mut self.buffer)).into_owned();
            if line.ends_with('\r') {
                line.pop();
            }
            if let Some(payload) = line.strip_prefix("data:") {
                self.data_lines
                    .push(payload.strip_prefix(' ').unwrap_or(payload).to_owned());
            }
        }
        (!self.data_lines.is_empty()).then(|| std::mem::take(&mut self.data_lines).join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_data_lines_across_chunk_boundaries() {
        let mut parser = SseParser::new();
        assert_eq!(parser.next_data(), None, "no complete line yet");
        parser.push(b"data: {\"a\":").unwrap();
        assert_eq!(parser.next_data(), None);
        parser.push(b"1}\r\nevent: ping\n\n").unwrap();
        assert_eq!(parser.next_data().as_deref(), Some("{\"a\":1}"));
        assert_eq!(parser.next_data(), None, "event/comment lines are skipped");
        parser.push(b"data: [DONE]\n\n").unwrap();
        assert_eq!(parser.next_data().as_deref(), Some("[DONE]"));
    }

    #[test]
    fn joins_multiline_data_and_flushes_trailing_line_on_finish() {
        let mut parser = SseParser::new();
        parser.push(b"data: {\"a\":\ndata: 1}\n\n").unwrap();
        assert_eq!(parser.next_data().as_deref(), Some("{\"a\":\n1}"));
        parser.push(b"data: [DONE]").unwrap();
        assert_eq!(parser.next_data(), None);
        assert_eq!(parser.finish().as_deref(), Some("[DONE]"));
        assert_eq!(parser.finish(), None);
    }

    #[test]
    fn rejects_unbounded_line_without_newline() {
        let mut parser = SseParser::new();
        let huge = vec![b'x'; MAX_LINE_BYTES + 1];
        assert!(parser.push(&huge).is_err());
    }

    #[test]
    fn data_payloads_without_the_optional_space_stay_verbatim() {
        let mut parser = SseParser::new();
        parser.push(b"data:no-space\n\n").unwrap();
        assert_eq!(parser.next_data().as_deref(), Some("no-space"));
    }

    #[test]
    fn invalid_utf8_inside_a_payload_is_replaced_not_panicking() {
        let mut parser = SseParser::new();
        parser
            .push(&[b'd', b'a', b't', b'a', b':', 0xff, b'\n', b'\n'])
            .unwrap();
        assert_eq!(parser.next_data().as_deref(), Some("\u{FFFD}"));
    }
}
