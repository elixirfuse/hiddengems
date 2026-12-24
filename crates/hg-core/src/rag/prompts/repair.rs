//! Asks a model to correct JSON. Nothing calls it today: [`crate::rag::json_repair`] fixes the
//! usual mistakes (fences, trailing commas, single quotes, unquoted keys, a missing end)
//! without a second model call. This is for the ones that it cannot fix.

/// Goes before the broken JSON.
pub const JSON_REPAIR_PROMPT: &str = "\
The text below was meant to be JSON, but it does not parse. Correct the syntax and keep every key and value. Reply with the JSON alone, without a comment or a code fence.

Text:";

pub fn repair_user_message(broken: &str) -> String {
    format!("{JSON_REPAIR_PROMPT}\n{broken}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broken_json_follows_the_request() {
        let message = repair_user_message("{'a': 1,}");
        assert!(message.contains("Reply with the JSON alone"));
        assert!(message.ends_with("Text:\n{'a': 1,}"));
    }
}
