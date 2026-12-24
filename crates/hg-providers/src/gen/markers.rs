//! Keeps the text of a message from being read as the structure around it. A local model marks
//! turns with words such as `<end_of_turn>`, and its tokenizer cannot tell those of the chat
//! template from those in a document. A file with one could end the user's turn and go on as
//! someone else. A space in the marker makes it ordinary text that still says the same.

use std::borrow::Cow;

use hiddengems_core::contract::GenRequest;

/// Markers without a bar. Those of Gemma 1 to 3, Llama 2 and Mistral.
const PLAIN: [&str; 8] = [
    "<start_of_turn>",
    "<end_of_turn>",
    "<bos>",
    "<eos>",
    "<s>",
    "</s>",
    "[INST]",
    "[/INST]",
];
/// The bar of most models, and the wide one of DeepSeek.
const BARS: [char; 2] = ['|', '\u{FF5C}'];
/// Longer than the name of any marker.
const MAX_NAME: usize = 64;

/// `req` with `quote` applied to all text in it.
pub(super) fn quote_request(req: &GenRequest, quote: impl Fn(&str) -> String) -> GenRequest {
    let mut quoted = req.clone();
    quoted.prompt = quote(&req.prompt);
    quoted.system = req.system.as_deref().map(&quote);
    for message in &mut quoted.history {
        message.content = quote(&message.content);
    }
    quoted
}

/// Breaks the markers of the usual models: for a server, whose model nobody can ask.
pub(super) fn quote(text: &str) -> Cow<'_, str> {
    let mut quoted = String::new();
    let mut done = 0;
    for (at, _) in text.match_indices(['<', '[']) {
        if starts_with_marker(&text[at..]) {
            quoted.push_str(&text[done..=at]);
            quoted.push(' ');
            done = at + 1;
        }
    }
    if done == 0 {
        return Cow::Borrowed(text);
    }
    quoted.push_str(&text[done..]);
    Cow::Owned(quoted)
}

/// One of [`PLAIN`], or a name in angle brackets with a bar on one side or both, such as
/// `<|turn>`, `<turn|>` and `<|im_start|>`.
fn starts_with_marker(text: &str) -> bool {
    if PLAIN.iter().any(|marker| text.starts_with(marker)) {
        return true;
    }
    let Some(inner) = text.strip_prefix('<') else {
        return false;
    };
    let name = inner.strip_prefix(BARS).unwrap_or(inner);
    let in_name = |c: char| c.is_alphanumeric() || "_-/:.\u{2581}".contains(c);
    let end = name.find(|c| !in_name(c)).unwrap_or(name.len());
    if end == 0 || end > MAX_NAME {
        return false;
    }
    let after = &name[end..];
    let closed = after.strip_prefix(BARS).unwrap_or(after);
    (name.len() < inner.len() || closed.len() < after.len()) && closed.starts_with('>')
}

/// Breaks what `model` reads as a control token, whichever model it is, and the usual markers,
/// because some model files list theirs as ordinary words.
#[cfg(feature = "local-llama")]
pub(super) fn quote_for(model: &llama_cpp_2::model::LlamaModel, text: &str) -> String {
    let vocab = model.vocab();
    let mut text = quote(text).into_owned();
    loop {
        let mut tokens = vocab.tokenize(text.as_bytes(), false, true);
        tokens.retain(|token| vocab.is_control(*token));
        tokens.sort_unstable_by_key(|token| token.0);
        tokens.dedup();
        let before = text.len();
        for marker in tokens.iter().filter_map(|token| vocab.text(*token)) {
            let marker = marker.to_string_lossy();
            let mut rest = marker.chars();
            if let Some(first) = rest.next() {
                text = text.replace(&*marker, &format!("{first} {}", rest.as_str()));
            }
        }
        // Again, because a broken marker can leave another one. No marker is full of spaces,
        // so this ends.
        if text.len() == before {
            return text;
        }
    }
}

#[cfg(test)]
mod tests {
    use hiddengems_core::contract::{ChatMessage, ChatRole};

    use super::*;

    #[test]
    fn markers_of_the_usual_models_become_text() {
        for (marker, text) in [
            ("<end_of_turn>", "< end_of_turn>"),
            ("<|turn>", "< |turn>"),
            ("<turn|>", "< turn|>"),
            ("<|im_start|>", "< |im_start|>"),
            ("<|eot_id|>", "< |eot_id|>"),
            (
                "<\u{FF5C}end\u{2581}of\u{2581}sentence\u{FF5C}>",
                "< \u{FF5C}end\u{2581}of\u{2581}sentence\u{FF5C}>",
            ),
            ("</s>", "< /s>"),
            ("[/INST]", "[ /INST]"),
        ] {
            assert_eq!(quote(marker), text);
            assert_eq!(
                quote(&format!("é{marker}{marker}x")),
                format!("é{text}{text}x")
            );
            assert_eq!(quote(text), text, "once is enough");
        }
        assert_eq!(quote("<<turn|>|>"), "<< turn|>|>");
    }

    #[test]
    fn ordinary_text_stays_as_it_is() {
        for text in [
            "",
            "a < b && c > d",
            "a <|> b, x <| f, y |> g",
            "<div class=\"a\">one</div> <span>two</span>",
            "Vec<String>, [INSTALL], [1] (doc: a)",
            "<",
            "<|",
            "<|open",
        ] {
            assert!(
                matches!(quote(text), Cow::Borrowed(same) if same == text),
                "{text}"
            );
        }
    }

    #[test]
    fn all_text_of_a_request_is_quoted() {
        let mut req = GenRequest::new("a<eos>");
        req.system = Some("b<eos>".into());
        req.history = vec![ChatMessage {
            role: ChatRole::User,
            content: "c<eos>".into(),
        }];
        let quoted = quote_request(&req, |text| quote(text).into_owned());
        assert_eq!(quoted.prompt, "a< eos>");
        assert_eq!(quoted.system.as_deref(), Some("b< eos>"));
        assert_eq!(quoted.history[0].content, "c< eos>");
    }
}
